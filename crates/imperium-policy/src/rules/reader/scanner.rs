//! The POSIX reader: a character scanner that splits a line into commands and redirects.

use super::wrappers::{env_scripts, launched};
use super::{
    CommandAnalysis, CommandPart, Dialect, MAX_DEPTH, MAX_LINE, MAX_NEST, Redirect, RedirectKind,
    analyse_at, finish, uncertain, unquote,
};

// ---------------------------------------------------------------------------------------
// The POSIX reader
// ---------------------------------------------------------------------------------------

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
    ReadWrite,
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
    depth: usize,
    /// How many `list` calls are open: a line that nests deeper is not read.
    nest: usize,
}

impl Scanner {
    fn new(text: &str, depth: usize) -> Self {
        Self {
            chars: text.chars().collect(),
            pos: 0,
            parts: Vec::new(),
            redirects: Vec::new(),
            ok: true,
            heredocs: Vec::new(),
            depth,
            nest: 0,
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
        if self.nest >= MAX_NEST {
            self.ok = false;
            self.pos = self.chars.len();
            return false;
        }
        self.nest += 1;
        let found = self.list_inner(close);
        self.nest -= 1;
        found
    }

    fn list_inner(&mut self, close: Close) -> bool {
        let mut cmd = Cmd::default();
        // The last separator needs a command after it (`&&`, `||`, `|`, `|&`).
        let mut dangling = false;
        // A command or group came before the cursor since the last separator.
        let mut left = false;
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' => {
                    cmd.end_word();
                    self.pos += 1;
                }
                '\r' => self.carriage_return(&mut cmd),
                '\n' => self.newline(&mut cmd, &mut dangling, &mut left),
                '\\' => self.backslash(&mut cmd, close),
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
                '$' => self.dollar(&mut cmd),
                '#' if !cmd.has_word => self.comment(),
                ';' => self.semicolon(&mut cmd, &mut dangling, &mut left),
                '&' => self.ampersand(&mut cmd, &mut dangling, &mut left),
                '|' => self.pipe(&mut cmd, &mut dangling, &mut left),
                '(' => self.open_paren(&mut cmd, &mut dangling, &mut left),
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

    /// A `\r`: a `\r\n` pair is skipped, a bare one is kept in the word.
    fn carriage_return(&mut self, cmd: &mut Cmd) {
        if self.peek_at(1) == Some('\n') {
            self.pos += 1;
        } else {
            // Bash keeps a bare carriage return in the word: so does the reader,
            // but a line that holds one is not read as a whole.
            self.ok = false;
            cmd.push('\r');
            self.pos += 1;
        }
    }

    /// A newline: ends the part and reads the bodies of the here-documents waiting for one.
    fn newline(&mut self, cmd: &mut Cmd, dangling: &mut bool, left: &mut bool) {
        self.pos += 1;
        if !cmd.is_empty() {
            *dangling = false;
        }
        self.end_part(cmd);
        *left = false;
        self.read_heredoc_bodies();
    }

    /// A backslash: a continuation, an escaped backtick or an escaped character.
    fn backslash(&mut self, cmd: &mut Cmd, close: Close) {
        match self.peek_at(1) {
            // A line continuation joins what is on both sides of it.
            Some('\n') => self.pos += 2,
            Some('`') if close == Close::Backtick => {
                self.ok = false;
                cmd.push_str("\\`");
                self.pos += 2;
            }
            Some(next) => {
                cmd.push('\\');
                cmd.push(next);
                self.pos += 2;
            }
            None => {
                cmd.push('\\');
                self.pos += 1;
            }
        }
    }

    /// A `#` that starts a word: the rest of the line is a comment.
    fn comment(&mut self) {
        while self.peek().is_some_and(|c| c != '\n') {
            self.pos += 1;
        }
    }

    /// A `;` or `;;`.
    fn semicolon(&mut self, cmd: &mut Cmd, dangling: &mut bool, left: &mut bool) {
        self.pos += 1;
        if self.peek() == Some(';') {
            self.pos += 1;
        }
        self.sequence(cmd, dangling, left);
    }

    /// A `&`: `&&`, an `&>` redirect or a lone `&`.
    fn ampersand(&mut self, cmd: &mut Cmd, dangling: &mut bool, left: &mut bool) {
        if self.peek_at(1) == Some('&') {
            self.pos += 2;
            self.operator(cmd, dangling, left);
        } else if self.peek_at(1) == Some('>') {
            self.pos += 1;
            let op = self.read_operator();
            self.redirect(cmd, op);
        } else {
            self.pos += 1;
            self.sequence(cmd, dangling, left);
        }
    }

    /// A `|`, `||` or `|&`.
    fn pipe(&mut self, cmd: &mut Cmd, dangling: &mut bool, left: &mut bool) {
        self.pos += 1;
        if matches!(self.peek(), Some('|' | '&')) {
            self.pos += 1;
        }
        self.operator(cmd, dangling, left);
    }

    /// A `(`: a subshell group, or what is not read (a function or an array assignment).
    fn open_paren(&mut self, cmd: &mut Cmd, dangling: &mut bool, left: &mut bool) {
        if cmd.is_empty() {
            self.pos += 1;
            if !self.list(Close::Paren) {
                self.ok = false;
            }
            *dangling = false;
            *left = true;
        } else {
            // A function definition or an array assignment: not read.
            self.ok = false;
            cmd.end_word();
            self.end_part(cmd);
            self.pos += 1;
            if !self.list(Close::Paren) {
                self.ok = false;
            }
        }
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
                '$' => match self.peek_at(1) {
                    Some('(') => self.dollar_paren(cmd),
                    Some('{') => self.dollar_brace(cmd),
                    _ => {
                        cmd.push('$');
                        self.pos += 1;
                    }
                },
                '`' => self.backtick(cmd),
                _ => {
                    cmd.push(c);
                    self.pos += 1;
                }
            }
        }
        self.ok = false;
    }

    /// A `$` outside quotes.
    fn dollar(&mut self, cmd: &mut Cmd) {
        match self.peek_at(1) {
            Some('(') => self.dollar_paren(cmd),
            Some('{') => self.dollar_brace(cmd),
            Some('\'') => {
                // ANSI-C quoting has its own escapes: not modelled.
                self.ok = false;
                cmd.push('$');
                self.pos += 1;
            }
            _ => {
                cmd.push('$');
                self.pos += 1;
            }
        }
    }

    /// `${` at `pos`: only `${NAME}` is read; anything else (`${x#'"'}`, `${x:-$(cmd)}`) can
    /// hide quotes and commands the reader does not model.
    fn dollar_brace(&mut self, cmd: &mut Cmd) {
        let mut end = self.pos + 2;
        while self
            .chars
            .get(end)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
        {
            end += 1;
        }
        if end > self.pos + 2 && self.chars.get(end) == Some(&'}') {
            self.pos += 1;
            cmd.push('$');
            cmd.push_str(&self.chars[self.pos..=end].iter().collect::<String>());
            self.pos = end + 1;
        } else {
            self.ok = false;
            cmd.push('$');
            self.pos += 1;
        }
    }

    /// `$(...)` or `$((...))` at `pos`: the inner commands become parts, the raw text joins the
    /// word.
    fn dollar_paren(&mut self, cmd: &mut Cmd) {
        let start = self.pos;
        if self.peek_at(2) == Some('(') {
            self.arithmetic();
        } else {
            self.pos += 2;
            if !self.list(Close::Paren) {
                self.ok = false;
            }
        }
        cmd.push_str(&self.slice(start));
    }

    /// `$((` at `pos`. Arithmetic runs no command, so it is read only when it is plainly
    /// arithmetic: the closing `))` is contiguous and no quote, backtick or `$(` appears
    /// inside. Otherwise bash may read `$( (` as a command substitution holding a subshell.
    fn arithmetic(&mut self) {
        self.pos += 3;
        let mut depth = 0usize;
        loop {
            let Some(c) = self.peek() else {
                self.ok = false;
                return;
            };
            match c {
                '`' => {
                    // Read so that deny and ask rules see the command, but not trusted.
                    self.ok = false;
                    self.backtick(&mut Cmd::default());
                }
                '$' if self.peek_at(1) == Some('(') => {
                    self.ok = false;
                    self.dollar_paren(&mut Cmd::default());
                }
                '\'' | '"' | '\\' => {
                    self.ok = false;
                    self.pos += 1;
                }
                '(' => {
                    depth += 1;
                    self.pos += 1;
                }
                ')' if depth > 0 => {
                    depth -= 1;
                    self.pos += 1;
                }
                ')' => {
                    if self.peek_at(1) != Some(')') {
                        self.ok = false;
                        self.pos += 1;
                    } else {
                        self.pos += 2;
                    }
                    return;
                }
                _ => self.pos += 1,
            }
        }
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
                    Op::ReadWrite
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
            Op::ReadWrite => {
                self.record(RedirectKind::Output, &value);
                self.record(RedirectKind::Input, &value);
            }
            Op::DupOut => {
                let descriptor = value.chars().all(|c| c.is_ascii_digit()) || value == "-";
                if !descriptor {
                    self.record(RedirectKind::Output, &value);
                }
            }
            Op::DupIn | Op::HereString => {}
            Op::HereDoc { strip_tabs } => {
                let plain = |text: &str| {
                    !text.is_empty()
                        && text
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
                };
                let (delimiter, expands) = if plain(&raw) {
                    (raw.clone(), true)
                } else if let Some(inner) = raw
                    .strip_prefix('\\')
                    .or_else(|| raw.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')))
                    .or_else(|| raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')))
                    .filter(|inner| plain(inner))
                {
                    (inner.to_string(), false)
                } else {
                    // `$'EOF'`, `E"O"F`, `$EOF`: the delimiter is not what it looks like.
                    self.ok = false;
                    (value, false)
                };
                self.heredocs.push(Heredoc {
                    delimiter,
                    strip_tabs,
                    expands,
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
                '$' => self.dollar(&mut word),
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
        let mut inner = Scanner::new(body, self.depth);
        while let Some(c) = inner.peek() {
            let mut scratch = Cmd::default();
            match c {
                '\\' => inner.pos += 2,
                '$' if inner.peek_at(1) == Some('(') => inner.dollar_paren(&mut scratch),
                '$' if inner.peek_at(1) == Some('{') => inner.dollar_brace(&mut scratch),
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
        self.add_part(&words, 0, false);
    }

    /// Records a command, and the commands and scripts it launches.
    fn add_part(&mut self, words: &[String], nesting: usize, embedded: bool) {
        let mut part = CommandPart::new(words);
        part.embedded = embedded;
        let (mut scripts, commands) = launched(&part.core);
        // `env -S` scripts were set aside while the part was built.
        scripts.extend(env_scripts(words));
        scripts.sort();
        scripts.dedup();
        if (!scripts.is_empty() || !commands.is_empty()) && self.depth + nesting >= MAX_DEPTH {
            part.dynamic = true;
            self.ok = false;
        } else {
            for script in scripts {
                let inner = analyse_at(&script, Dialect::Posix, self.depth + nesting + 1);
                if !inner.parseable {
                    part.dynamic = true;
                    self.ok = false;
                }
                self.parts
                    .extend(inner.parts.into_iter().map(|mut inner_part| {
                        inner_part.embedded = true;
                        inner_part
                    }));
                self.redirects.extend(inner.redirects);
            }
        }
        self.parts.push(part);
        if self.depth + nesting < MAX_DEPTH {
            for command in commands {
                self.add_part(&command, nesting + 1, true);
            }
        }
    }
}

pub(super) fn analyse_posix(line: &str, depth: usize) -> CommandAnalysis {
    // A longer line is read only as far as the limit and is never allowed.
    let too_long = line.chars().count() > MAX_LINE;
    let head: String = line.chars().take(MAX_LINE).collect();
    let mut scanner = Scanner::new(&head, depth);
    let closed = scanner.list(Close::Eof);
    let parseable = scanner.ok && closed && scanner.heredocs.is_empty() && !too_long;
    finish(scanner.parts, parseable, scanner.redirects)
}
