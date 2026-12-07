//! The command-line reader: splits a line into the commands a `Bash(...)` rule is matched
//! against, and lists the files it redirects to or from.
//!
//! The reader is not a shell, and it fails closed: whatever it does not model exactly makes the
//! line unparseable, so no allow rule matches it, while deny and ask rules still match the
//! parts it could read. It models the POSIX shell ([`Dialect::Posix`]) and, apart, `cmd /C`
//! ([`Dialect::Cmd`]), which Windows runs commands through.
//!
//! Unparseable in the POSIX dialect: an open quote, substitution, group or here-document; a
//! dangling `&&`, `||` or `|`; a stray `)`; `$'...'`; a `${` that is not a plain `${NAME}`; a
//! backtick inside a backtick substitution; `$((` without a contiguous `))` or with quotes,
//! backticks or `$(` inside; a here-document delimiter that is not a plain word (alone or
//! quoted whole); a bare carriage return; a line over [`MAX_LINE`] characters.
//!
//! A part is matched in every form that remains as wrappers and leading assignments are
//! stripped (see [`CommandPart`]), and a part whose program the reader cannot name (`$CMD`,
//! `/bin/r?`, `{rm,-rf}`) is forced to match every deny and ask rule.

use super::RuleKind;
use super::bash::SAFE_ASSIGNMENTS;

/// The longest command line a part is read from; a longer line is unparseable.
pub const MAX_LINE: usize = 10_000;

/// How many substitutions, groups and backticks may nest before a line is not read.
const MAX_NEST: usize = 64;

/// How deep `sh -c`, `eval`, `xargs`, `find -exec` and the like are read.
const MAX_DEPTH: usize = 3;

/// The shell that runs the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// `sh`, `bash`, `zsh`: Unix, and Git Bash.
    Posix,
    /// `cmd /C`: where `'` and `#` are literal, `&`, `&&`, `||` and `|` separate commands, and
    /// `^`, `%` and `!` change what a line means.
    ///
    /// Wiring requirement: when this dialect is used, the command must run with
    /// `NoDefaultCurrentDirectoryInExePath=1` in its environment, so that a `git.bat` in the
    /// workspace cannot shadow `git` (cmd searches the current directory first otherwise), and
    /// the reader's view of which program runs stays true.
    Cmd,
}

/// Where a redirect or `tee` points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectKind {
    /// `>`, `>>`, `>|`, `&>`, `2>`, `time -o`, and the files `tee` writes: checked as `Edit`
    /// calls.
    Output,
    /// `<`: checked as a `Read` call.
    Input,
}

/// A file the line redirects to or reads from. `<>` yields one of each.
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
    /// The program cannot be named from the text (a variable, a glob, a brace list, a
    /// substitution), or the command it launches could not be read: the part matches every
    /// deny and ask rule and no allow rule.
    pub dynamic: bool,
    /// The part was found inside a script or launcher argument (`sh -c`, `eval`, `xargs`,
    /// `find -exec`): deny and ask rules match it, allow rules need not cover it.
    pub embedded: bool,
    forms: Vec<Form>,
    /// Forms whose program is unquoted, lower-cased and reduced to its file name, for deny and
    /// ask rules only.
    named_forms: Vec<String>,
    /// Files a wrapper writes (`time -o FILE`).
    outputs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Form {
    text: String,
    /// An allow rule may match this form: no unsafe assignment and no launcher (`sudo`, `env`)
    /// was stripped to reach it.
    allow: bool,
}

impl CommandPart {
    /// The texts a pattern of `kind` is tried against, and whether the part matches every
    /// pattern of that kind.
    pub(super) fn candidates(&self, kind: RuleKind) -> impl Iterator<Item = &str> {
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

/// A command line read into its commands and redirects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandAnalysis {
    /// Every command the line may run, in order, nested ones included.
    pub parts: Vec<CommandPart>,
    /// Whether the whole line was read. An unparseable line is never allowed by a pattern.
    pub parseable: bool,
    /// Files redirected to or from, and the files `tee` and `time -o` write.
    pub redirects: Vec<Redirect>,
}

/// Reads `line` into its commands and redirects.
#[must_use]
pub fn analyse(line: &str, dialect: Dialect) -> CommandAnalysis {
    analyse_at(line, dialect, 0)
}

fn analyse_at(line: &str, dialect: Dialect, depth: usize) -> CommandAnalysis {
    match dialect {
        Dialect::Posix => analyse_posix(line, depth),
        Dialect::Cmd => analyse_cmd(line),
    }
}

fn analyse_posix(line: &str, depth: usize) -> CommandAnalysis {
    // A longer line is read only as far as the limit and is never allowed.
    let too_long = line.chars().count() > MAX_LINE;
    let head: String = line.chars().take(MAX_LINE).collect();
    let mut scanner = Scanner::new(&head, depth);
    let closed = scanner.list(Close::Eof);
    let parseable = scanner.ok && closed && scanner.heredocs.is_empty() && !too_long;
    finish(scanner.parts, parseable, scanner.redirects)
}

fn finish(
    parts: Vec<CommandPart>,
    parseable: bool,
    mut redirects: Vec<Redirect>,
) -> CommandAnalysis {
    for part in &parts {
        redirects.extend(tee_targets(&part.core));
        redirects.extend(part.outputs.iter().map(|target| output(target)));
    }
    CommandAnalysis {
        parts,
        parseable,
        redirects,
    }
}

fn output(target: &str) -> Redirect {
    Redirect {
        kind: RedirectKind::Output,
        uncertain: uncertain(target),
        target: target.to_string(),
    }
}

/// The program's name as a deny or ask rule should see it: unquoted, lower-cased, without a
/// folder or `.exe`, `.cmd`, `.bat`.
pub(crate) fn program_name(word: &str) -> String {
    name_of(&unquote(word))
}

/// The file name of a program path, lower-cased, without `.exe`, `.cmd` or `.bat`.
pub(crate) fn name_of(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let lower = name.to_ascii_lowercase();
    [
        ".exe", ".cmd", ".bat", ".com", ".vbs", ".js", ".ps1", ".msc",
    ]
    .iter()
    .find_map(|suffix| lower.strip_suffix(suffix))
    .unwrap_or(&lower)
    .to_string()
}

/// The files a `tee` command writes: every argument that is not an option.
fn tee_targets(core: &[String]) -> Vec<Redirect> {
    if core.first().map(|word| program_name(word)).as_deref() != Some("tee") {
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
            targets.push(output(&unquote(word)));
        }
    }
    targets
}

/// `word` with quotes and backslashes removed as the shell removes them.
pub(crate) fn unquote(word: &str) -> String {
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
            .any(|c| matches!(c, '*' | '?' | '[' | '{' | '$' | '`' | '%' | '!' | '^'))
}

/// The program is not a plain name once unquoted.
fn dynamic_program(word: &str) -> bool {
    unquote(word)
        .chars()
        .any(|c| matches!(c, '$' | '*' | '?' | '[' | '{' | '`'))
}

// ---------------------------------------------------------------------------------------
// Wrappers and launchers
// ---------------------------------------------------------------------------------------

/// What a leading wrapper takes off the front of a command.
struct Step {
    consumed: usize,
    /// A launcher (`sudo`, `env`, `exec`): stripped for deny and ask rules, never for allow.
    launcher: bool,
    /// A file the wrapper writes.
    output: Option<String>,
    /// A shell script the wrapper runs (`env -S 'cmd args'`).
    script: Option<String>,
}

impl Step {
    fn of(consumed: usize, words: &[String]) -> Option<Self> {
        (consumed > 0 && consumed < words.len()).then_some(Self {
            consumed,
            launcher: false,
            output: None,
            script: None,
        })
    }

    fn launcher(consumed: usize, words: &[String]) -> Option<Self> {
        Self::of(consumed, words).map(|step| Self {
            launcher: true,
            ..step
        })
    }
}

/// Index of the first word after the options that start at `words[1]`. A flag in
/// `value_flags` takes the next word too.
fn options_end(words: &[String], value_flags: &[&str]) -> usize {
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
    at.min(words.len())
}

/// The wrapper or launcher `words` starts with, if it runs something after itself.
fn wrapper_step(words: &[String]) -> Option<Step> {
    let name = program_name(words.first()?);
    // A wrapper written with a path, quotes, another case or `.exe` is still a wrapper for
    // deny and ask rules, but an allow rule must not look past it: `./nohup` is not `nohup`.
    let bare = words.first().is_some_and(|word| *word == name);
    let step = match name.as_str() {
        "timeout" => Step::of(
            options_end(words, &["-k", "-s", "--kill-after", "--signal"]) + 1,
            words,
        ),
        "time" => {
            let mut at = 1;
            let mut output = None;
            while let Some(word) = words.get(at) {
                if word == "-o" || word == "--output" {
                    output = words.get(at + 1).map(|file| unquote(file));
                    at += 2;
                } else if let Some(file) = word.strip_prefix("--output=") {
                    output = Some(unquote(file));
                    at += 1;
                } else if word == "-f" || word == "--format" {
                    at += 2;
                } else if word.starts_with('-') && word != "-" {
                    at += 1;
                } else {
                    break;
                }
            }
            Step::of(at, words).map(|step| Step { output, ..step })
        }
        "nice" => Step::of(options_end(words, &["-n", "--adjustment"]), words),
        "stdbuf" => Step::of(
            options_end(words, &["-i", "-o", "-e", "--input", "--output", "--error"]),
            words,
        ),
        "command" => {
            let looks_up = words
                .get(1)
                .is_some_and(|w| w.starts_with('-') && w.contains(['v', 'V']));
            if looks_up {
                None
            } else {
                Step::of(options_end(words, &[]), words)
            }
        }
        "nohup" | "builtin" | "noglob" => Step::of(1, words),
        "xargs" => words
            .get(1)
            .filter(|w| !w.starts_with('-'))
            .and_then(|_| Step::of(1, words)),
        "env" => {
            let mut at = 1;
            while let Some(word) = words.get(at) {
                if word == "-S" || word == "--split-string" {
                    let script = words.get(at + 1).map(|text| unquote(text))?;
                    return Some(Step {
                        consumed: words.len(),
                        launcher: true,
                        output: None,
                        script: Some(script),
                    });
                }
                if let Some(script) = word.strip_prefix("--split-string=") {
                    return Some(Step {
                        consumed: words.len(),
                        launcher: true,
                        output: None,
                        script: Some(unquote(script)),
                    });
                }
                if word == "--" {
                    at += 1;
                    break;
                }
                if !word.starts_with('-') || word == "-" {
                    break;
                }
                at += if matches!(word.as_str(), "-u" | "--unset" | "-C" | "--chdir") {
                    2
                } else {
                    1
                };
            }
            Step::launcher(at, words)
        }
        "sudo" => Step::launcher(
            options_end(
                words,
                &[
                    "-u",
                    "-g",
                    "-C",
                    "-h",
                    "-p",
                    "-r",
                    "-t",
                    "-T",
                    "-U",
                    "-D",
                    "-R",
                    "--user",
                    "--group",
                    "--host",
                    "--prompt",
                    "--role",
                    "--type",
                    "--other-user",
                    "--chdir",
                    "--chroot",
                ],
            ),
            words,
        ),
        "doas" => Step::launcher(options_end(words, &["-u", "-C"]), words),
        "exec" => Step::launcher(options_end(words, &["-a"]), words),
        "coproc" => Step::launcher(1, words),
        _ => None,
    };
    step.map(|step| Step {
        launcher: step.launcher || !bare,
        ..step
    })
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

/// What a command launches that the rules must also see: shell scripts to read, and commands
/// (`xargs`, `find -exec`, `parallel`) to treat as parts of their own.
fn launched(core: &[String]) -> (Vec<String>, Vec<Vec<String>>) {
    let mut scripts = Vec::new();
    let mut commands = Vec::new();
    let Some(first) = core.first() else {
        return (scripts, commands);
    };
    match program_name(first).as_str() {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" | "mksh" | "fish" => {
            let mut at = 1;
            while let Some(word) = core.get(at) {
                let letters = word.strip_prefix('-').filter(|rest| !rest.starts_with('-'));
                if word == "--" || letters.is_none() {
                    break;
                }
                if letters.is_some_and(|letters| letters.contains('c')) {
                    if let Some(script) = core.get(at + 1) {
                        scripts.push(unquote(script));
                    }
                    break;
                }
                at += if matches!(word.as_str(), "-o" | "-O") {
                    2
                } else {
                    1
                };
            }
        }
        "eval" => {
            let joined = core[1..]
                .iter()
                .map(|word| unquote(word))
                .collect::<Vec<_>>()
                .join(" ");
            if !joined.trim().is_empty() {
                scripts.push(joined);
            }
        }
        "xargs" => {
            let at = options_end(
                core,
                &[
                    "-n",
                    "-P",
                    "-I",
                    "-L",
                    "-s",
                    "-d",
                    "-E",
                    "-a",
                    "--max-args",
                    "--max-procs",
                    "--replace",
                    "--max-lines",
                    "--delimiter",
                    "--eof",
                    "--arg-file",
                ],
            );
            if at < core.len() {
                commands.push(core[at..].to_vec());
            }
        }
        "parallel" => {
            let at = options_end(
                core,
                &[
                    "-j",
                    "-n",
                    "-N",
                    "-S",
                    "-a",
                    "--jobs",
                    "--max-args",
                    "--arg-file",
                    "--sshlogin",
                ],
            );
            let end = core[at..]
                .iter()
                .position(|word| word.starts_with(":::"))
                .map_or(core.len(), |at_marker| at + at_marker);
            if at < end {
                commands.push(core[at..end].to_vec());
            }
        }
        "find" => {
            let mut at = 1;
            while at < core.len() {
                if matches!(core[at].as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") {
                    let start = at + 1;
                    let end = core[start..]
                        .iter()
                        .position(|word| matches!(unquote(word).as_str(), ";" | "+"))
                        .map_or(core.len(), |found| start + found);
                    if start < end {
                        commands.push(core[start..end].to_vec());
                    }
                    at = end;
                }
                at += 1;
            }
        }
        _ => {}
    }
    (scripts, commands)
}

impl CommandPart {
    /// A part of a line read as POSIX words: wrappers, launchers and assignments stripped.
    fn new(words: &[String]) -> Self {
        let mut forms = vec![Form {
            text: words.join(" "),
            allow: true,
        }];
        let mut offsets = vec![0usize];
        let mut assigned = Vec::new();
        let mut outputs = Vec::new();
        let mut offset = 0;
        let mut allow = true;
        loop {
            let rest = &words[offset..];
            let consumed = if let Some(name) = rest.first().and_then(|w| assignment_name(w)) {
                if !SAFE_ASSIGNMENTS.contains(&name) {
                    allow = false;
                }
                assigned.push(name.to_string());
                1
            } else if let Some(step) = wrapper_step(rest) {
                allow &= !step.launcher;
                outputs.extend(step.output);
                if step.script.is_some() {
                    break;
                }
                step.consumed
            } else {
                break;
            };
            if consumed == 0 || consumed >= rest.len() {
                break;
            }
            offset += consumed;
            offsets.push(offset);
            forms.push(Form {
                text: words[offset..].join(" "),
                allow,
            });
        }
        let core = words[offset..].to_vec();
        let dynamic = offsets.iter().any(|start| {
            words[*start..]
                .first()
                .is_some_and(|word| assignment_name(word).is_none() && dynamic_program(word))
        });
        let named_forms = offsets
            .iter()
            .filter_map(|start| {
                let rest = &words[*start..];
                let first = rest.first()?;
                let name = program_name(first);
                let named = std::iter::once(name.as_str())
                    .chain(rest[1..].iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ");
                (named != rest.join(" ")).then_some(named)
            })
            .collect();
        Self {
            text: words.join(" "),
            assigned,
            core,
            dynamic,
            embedded: false,
            forms,
            named_forms,
            outputs,
        }
    }
}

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
                '\r' => {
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
                '\n' => {
                    self.pos += 1;
                    if !cmd.is_empty() {
                        dangling = false;
                    }
                    self.end_part(&mut cmd);
                    left = false;
                    self.read_heredoc_bodies();
                }
                '\\' => match self.peek_at(1) {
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
                },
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

/// The scripts of `env -S` launchers anywhere in a part's wrapper chain.
fn env_scripts(words: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    let mut offset = 0;
    loop {
        let rest = &words[offset..];
        let consumed = if assignment_name(rest.first().map_or("", String::as_str)).is_some() {
            1
        } else if let Some(step) = wrapper_step(rest) {
            if let Some(script) = step.script {
                found.push(script);
                break;
            }
            step.consumed
        } else {
            break;
        };
        if consumed == 0 || consumed >= rest.len() {
            break;
        }
        offset += consumed;
    }
    found
}

// ---------------------------------------------------------------------------------------
// The cmd reader
// ---------------------------------------------------------------------------------------

/// Reads a line the way `cmd /C` runs it. `'` and `#` mean nothing; `&`, `&&`, `||`, `|` and
/// a newline separate commands; a `"` span hides separators. `^`, `%` and `!` (escape,
/// variable and delayed-expansion characters), parentheses, a `"` span that holds a
/// metacharacter, an open `"` and a dangling operator make the line unparseable. Commands that
/// start another shell (`cmd`, `powershell`, `pwsh`, `wsl`, `bash`, `sh`) are not read through:
/// they match every deny and ask rule.
fn analyse_cmd(line: &str) -> CommandAnalysis {
    let mut ok = line.chars().count() <= MAX_LINE;
    let chars: Vec<char> = line.chars().take(MAX_LINE).collect();
    let mut parts = Vec::new();
    let mut redirects = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut has_word = false;
    let mut dangling = false;
    let mut left = false;
    let mut quoted = false;
    let mut i = 0;

    let end_word = |words: &mut Vec<String>, word: &mut String, has_word: &mut bool| {
        if *has_word {
            words.push(std::mem::take(word));
            *has_word = false;
        }
    };
    let end_part = |parts: &mut Vec<CommandPart>, words: &mut Vec<String>| {
        if !words.is_empty() {
            parts.push(cmd_part(words));
            words.clear();
        }
    };

    while i < chars.len() {
        let c = chars[i];
        if quoted {
            match c {
                '"' => quoted = false,
                '&' | '|' | '<' | '>' | '(' | ')' => ok = false,
                _ => {}
            }
            word.push(c);
            i += 1;
            continue;
        }
        match c {
            '^' | '%' | '!' | '(' | ')' => {
                ok = false;
                word.push(c);
                has_word = true;
                i += 1;
            }
            '"' => {
                quoted = true;
                word.push(c);
                has_word = true;
                i += 1;
            }
            ' ' | '\t' | '\r' => {
                end_word(&mut words, &mut word, &mut has_word);
                i += 1;
            }
            '\n' => {
                end_word(&mut words, &mut word, &mut has_word);
                if !words.is_empty() {
                    dangling = false;
                }
                end_part(&mut parts, &mut words);
                left = false;
                i += 1;
            }
            '&' | '|' => {
                end_word(&mut words, &mut word, &mut has_word);
                let doubled = chars.get(i + 1) == Some(&c);
                i += if doubled { 2 } else { 1 };
                if words.is_empty() && !left {
                    ok = false;
                }
                end_part(&mut parts, &mut words);
                // A lone `&` may end a line; the others need a command after them.
                dangling = doubled || c == '|';
                left = false;
            }
            '<' | '>' => {
                // A number right against the operator is the file descriptor.
                if has_word && word.chars().all(|d| d.is_ascii_digit()) {
                    word.clear();
                    has_word = false;
                } else {
                    end_word(&mut words, &mut word, &mut has_word);
                }
                i += 1;
                let kind = if c == '>' {
                    RedirectKind::Output
                } else {
                    RedirectKind::Input
                };
                if c == '>' && chars.get(i) == Some(&'>') {
                    i += 1;
                }
                let mut descriptor_dup = false;
                if chars.get(i) == Some(&'&') {
                    i += 1;
                    descriptor_dup = true;
                }
                while matches!(chars.get(i), Some(' ' | '\t')) {
                    i += 1;
                }
                let mut target = String::new();
                let mut in_quote = false;
                while let Some(&t) = chars.get(i) {
                    if !in_quote && matches!(t, ' ' | '\t' | '\r' | '\n' | '&' | '|' | '<' | '>') {
                        break;
                    }
                    if t == '"' {
                        in_quote = !in_quote;
                    } else {
                        target.push(t);
                    }
                    i += 1;
                }
                if in_quote {
                    ok = false;
                }
                let skip = (descriptor_dup
                    && (target == "-" || target.chars().all(|d| d.is_ascii_digit())))
                    || matches!(target.as_str(), "nul" | "NUL" | "/dev/null");
                if !skip {
                    redirects.push(Redirect {
                        kind,
                        uncertain: uncertain(&target),
                        target,
                    });
                }
            }
            _ => {
                word.push(c);
                has_word = true;
                i += 1;
            }
        }
        if has_word || !words.is_empty() {
            dangling = false;
            left = true;
        }
    }
    end_word(&mut words, &mut word, &mut has_word);
    let had_words = !words.is_empty();
    end_part(&mut parts, &mut words);
    if quoted || (dangling && !had_words) {
        ok = false;
    }
    finish(parts, ok, redirects)
}

/// A part of a `cmd` line: no wrappers or assignments, and the program compared without case,
/// folder or extension.
fn cmd_part(original: &[String]) -> CommandPart {
    // The only form an allow rule sees is the text as written: `cmd` runs `git/../evil.exe`
    // as a path, so the program is not cut at `/` for allow.
    let text = original.join(" ");
    // Deny and ask rules see two names for the program: the file name of the whole first
    // token (`C:/Windows/System32/curl.exe` is `curl`), and the name before the first `,`, `;`,
    // `=` or `/` (`del,/q` and `rd/s/q` run `del` and `rd`). A leading `@` only silences echo.
    let first = original[0].replace(['"', '^'], "");
    let first = first.trim_start_matches('@');
    let whole = name_of(first);
    let end = first.find([',', ';', '=', '/']).unwrap_or(first.len());
    let split = name_of(&first[..end]);
    let tail = first[end..].trim_start_matches([',', ';', '=']);
    let mut named_forms = Vec::new();
    let mut with_rest = |name: &str, extra: Option<&str>| {
        let words = std::iter::once(name)
            .chain(extra)
            .chain(original[1..].iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        if words != text && !named_forms.contains(&words) {
            named_forms.push(words);
        }
    };
    with_rest(&whole, None);
    with_rest(&split, (!tail.is_empty()).then_some(tail));
    let launches_shell = [&whole, &split].iter().any(|name| {
        matches!(
            name.as_str(),
            "cmd"
                | "powershell"
                | "pwsh"
                | "wsl"
                | "bash"
                | "sh"
                | "start"
                | "call"
                | "forfiles"
                | "wscript"
                | "cscript"
                | "mshta"
                | "rundll32"
                | "schtasks"
                | "runas"
        )
    });
    CommandPart {
        text: text.clone(),
        assigned: Vec::new(),
        core: original.to_vec(),
        dynamic: launches_shell || original[0].contains(['%', '!']),
        embedded: false,
        named_forms,
        forms: vec![Form { text, allow: true }],
        outputs: Vec::new(),
    }
}
