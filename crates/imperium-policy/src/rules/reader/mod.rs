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
use cmdline::analyse_cmd;
use scanner::analyse_posix;

mod cmdline;
mod scanner;
mod wrappers;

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
