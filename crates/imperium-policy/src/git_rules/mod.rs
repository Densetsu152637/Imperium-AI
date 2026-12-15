//! The git rules of the policy pack, enforced by the floor instead of trusted to instructions:
//! a subagent never pushes (see [`crate::permissions::Caller`]), and no agent skips a hook
//! (`--no-verify`, `core.hooksPath`) without asking.
//!
//! What a command line does is read with the command-line reader ([`crate::rules::analyse`]),
//! never by a second parser here: its parts already have wrappers (`env`, `sudo`, `nice`,
//! `timeout`, `time`, `command`, `exec`, `nohup`), shell scripts (`sh -c`, `eval`, `env -S`) and
//! launchers (`xargs`, `find -exec`, `parallel`) stripped. Three things are added on top, because
//! the reader reads `cmd` and PowerShell only in a dialect of its own: a `cmd /c` or
//! `powershell -Command` string is read again in each dialect, `git` options are skipped to the
//! subcommand, and a `git -c alias.x=…` alias is followed.
//!
//! The result only ever makes a call stricter: a push that was read is refused for a subagent, a
//! push that is only guessed asks, and a hook bypass asks. It never feeds an allow, so a spelling
//! that is read wrongly can ask once too often but cannot open anything. Where a line cannot be
//! read (an unparseable or over-long line, a program named by a variable, an encoded PowerShell
//! command, a launcher whose words come from elsewhere) the words of the whole line are looked at
//! instead: `git` and `push` together count as a guessed push, and a bypass spelling beside `git`
//! as a bypass. As with the rest of the floor this is a guard against an agent's mistakes, not a
//! boundary: a script or a program that pushes itself is not seen.

use crate::rules::reader::{Dialect, analyse, name_of, program_name, unquote};
use config::{config_spellings, words_of_line};
use git::{environment_aliases, gh_words, git_subcommand, git_words};
use scripts::{
    Script, cmd_script, iex_script, powershell_script, shell_script, start_process_words,
    wsl_command,
};

mod config;
mod git;
mod scripts;
#[cfg(test)]
mod tests;

/// How deep a shell string inside a shell string is read.
const MAX_DEPTH: usize = 3;

/// What a command line does with git that the git rules care about.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GitUse {
    /// Some command, as the reader read it, pushes: `git push` in any spelling, `git
    /// send-pack`, `git subtree push`, `git svn dcommit`, `gh repo create --push`, or defines
    /// an alias that could. A subagent's call is refused.
    pub(crate) push: bool,
    /// A push is guessed but was not read: the words of a line that could not be read name `git`
    /// beside `push`, an alias is set through the environment, or `gh repo sync` updates a
    /// remote. A subagent's call asks, in every mode, instead of being refused.
    pub(crate) may_push: bool,
    /// Some command skips a hook: `--no-verify`, `git commit -n`, or a `core.hooksPath`
    /// override.
    pub(crate) bypasses_hooks: bool,
}

/// What `line` does with git.
pub(crate) fn scan(line: &str) -> GitUse {
    let mut found = GitUse::default();
    scan_line(line, 0, &mut found);
    found
}

fn scan_line(line: &str, depth: usize, found: &mut GitUse) {
    if depth > MAX_DEPTH {
        // Nested past what is read: look at the words as they stand.
        words_of_line(line, found);
        return;
    }
    // Both dialects: the line is read as the shell that runs it reads it, which is not known
    // here, and each flag only makes the result stricter. Only the POSIX reading says the line
    // is unreadable as a whole: `cmd`'s reader gives up on any parenthesis, `!` or `%`, which a
    // commit message holds as often as not.
    for dialect in [Dialect::Posix, Dialect::Cmd] {
        let analysis = analyse(line, dialect);
        let mut unclear = dialect == Dialect::Posix && !analysis.parseable;
        for part in &analysis.parts {
            unclear |= dialect == Dialect::Posix && part.dynamic;
            // A program word holding `cmd`'s variables (`%G% push`, `!G! push`) is named only
            // when the line runs. Looked at in the POSIX reading, whose parts text in single
            // quotes does not split as `cmd`'s do.
            unclear |= dialect == Dialect::Posix
                && part
                    .core
                    .first()
                    .is_some_and(|program| program.contains(['%', '!']));
            if dialect == Dialect::Posix {
                environment_aliases(part, found);
            }
            unclear |= scan_words(&part.core, depth, found);
            if dialect == Dialect::Cmd {
                // `cmd` ends a command's name at `,`, `;`, `=` and `/` (`git,push`, `git/push`):
                // what follows is its first argument.
                if let Some(first) = part.core.first()
                    && let Some(at) = first.find([',', ';', '=', '/'])
                    && at > 0
                {
                    let mut split = vec![first[..at].to_string()];
                    let tail = first[at + 1..].trim_start_matches([',', ';', '=']);
                    if !tail.is_empty() {
                        split.push(tail.to_string());
                    }
                    split.extend(part.core[1..].iter().cloned());
                    unclear |= scan_words(&split, depth, found);
                }
            }
        }
        if unclear {
            words_of_line(line, found);
        }
    }
    config_spellings(line, found);
}

/// A program word's name, as the shells and `cmd` read it: with the quotes, backslashes and `^`
/// the POSIX reader takes away (`g"i"t`), or with a Windows path kept whole
/// (`C:/Git/bin/git.exe`). The first reading that names a program the git rules know is
/// used.
fn program_of(word: &str) -> String {
    const KNOWN: &[&str] = &[
        "git",
        "sh",
        "bash",
        "zsh",
        "dash",
        "ksh",
        "ash",
        "mksh",
        "fish",
        "cmd",
        "powershell",
        "pwsh",
        "su",
        "runuser",
        "wsl",
        "call",
        "start",
        "xargs",
        "parallel",
        "iex",
        "invoke-expression",
        "start-process",
        "saps",
        "gh",
    ];
    let candidates = [program_name(word), name_of(&word.replace(['"', '^'], ""))];
    for name in &candidates {
        if KNOWN.contains(&name.as_str()) || (name.starts_with("git-") && name.len() > 4) {
            return name.clone();
        }
    }
    let [first, _] = candidates;
    first
}

/// Whether the words launch something the floor could not read (`xargs`, a PowerShell encoded
/// command, `git` without a subcommand, launchers nested deeper than is read); the whole line's
/// words are then looked at.
fn scan_words(words: &[String], depth: usize, found: &mut GitUse) -> bool {
    if depth > MAX_DEPTH {
        // `start start start …` and the like: past this, the words of the line are looked at
        // instead, which keeps the launchers below from branching without end.
        return true;
    }
    let Some(first) = words.first() else {
        return false;
    };
    let name = program_of(first);
    let args = &words[1..];
    match name.as_str() {
        "git" => git_words(args, depth, &[], found),
        "gh" => {
            gh_words(args, found);
            false
        }
        // The program files `git-push` and the like.
        other if other.starts_with("git-") => {
            git_subcommand(&other[4..], args, found);
            false
        }
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" | "mksh" | "fish" => {
            // A shell reading commands from standard input or a file has no string to read.
            if let Some(script) = shell_script(args) {
                scan_line(&script, depth + 1, found);
            }
            false
        }
        "cmd" => {
            if let Some(script) = cmd_script(args) {
                scan_line(&script, depth + 1, found);
            }
            false
        }
        "powershell" | "pwsh" => match powershell_script(args) {
            Script::Text(script) => {
                scan_line(&script, depth + 1, found);
                false
            }
            Script::Unreadable => true,
            Script::None => false,
        },
        "su" | "runuser" => {
            if let Some(at) = args
                .iter()
                .position(|word| word == "-c" || word == "--command")
                && let Some(script) = args.get(at + 1)
            {
                scan_line(&unquote(script), depth + 1, found);
            }
            false
        }
        "wsl" => scan_words(wsl_command(args), depth + 1, found),
        "call" => scan_words(args, depth + 1, found),
        "start" => scan_start(args, depth, found),
        "start-process" | "saps" => scan_words(&start_process_words(args), depth + 1, found),
        "iex" | "invoke-expression" => {
            scan_line(&iex_script(args), depth + 1, found);
            false
        }
        // Their commands come from elsewhere; what the reader could read of them is scanned as
        // parts of their own.
        "xargs" | "parallel" => true,
        _ => false,
    }
}

/// `cmd`'s `start [/switches] ["title"] command ...`, or PowerShell's alias of `Start-Process`:
/// whether the line must be looked at as a whole.
fn scan_start(args: &[String], depth: usize, found: &mut GitUse) -> bool {
    let rest: Vec<String> = args
        .iter()
        .skip_while(|word| word.starts_with('/'))
        .cloned()
        .collect();
    let plain = scan_words(&rest, depth + 1, found);
    let titled = scan_words(rest.get(1..).unwrap_or_default(), depth + 1, found);
    let started = start_process_words(args);
    plain | titled | (!started.is_empty() && scan_words(&started, depth + 1, found))
}
