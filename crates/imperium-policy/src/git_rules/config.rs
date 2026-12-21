//! The spellings of a hook or alias setting that do not depend on how a line was read, and the
//! words of a line that could not be read.

use super::git::{no_verify_option, short_cluster_has_n};
use super::{GitUse, program_of};
use crate::rules::reader::{Dialect, analyse, unquote};

/// Spellings of the two settings that do not depend on how the command was read: a
/// `core.hooksPath` override (`-c`, `--config-env`, `git config`, `GIT_CONFIG_*` and
/// `GIT_CONFIG_PARAMETERS` in the environment) and an alias set through the environment. The
/// line is looked at with its quotes, escapes and `^` removed, so `core.hooks""Path` is read as
/// it runs. A false alarm (a command that merely names the setting beside `git`) only asks; a
/// line that is one `git config` read (`git config --get core.hooksPath`) does not.
pub(super) fn config_spellings(line: &str, found: &mut GitUse) {
    let flat: String = line
        .chars()
        .filter(|c| !matches!(c, '"' | '\'' | '\\' | '^' | '`'))
        .collect::<String>()
        .to_ascii_lowercase();
    if !flat.contains("git") {
        return;
    }
    if (flat.contains("hookspath") || flat.contains("core.hook")) && !single_config_read(line) {
        found.bypasses_hooks = true;
    }
    if flat.contains("git_config") && flat.contains("alias.") {
        found.may_push = true;
    }
}

/// Whether `line` is one `git config` command, read alike in both dialects, that only reads a
/// setting: naming `core.hooksPath` there overrides nothing. An allowlist: exactly one read
/// action (`--get`, `--get-all`, `--get-regexp`, `--list`, `-l`, or `get` / `list` as the first
/// word), every other word a known option without a value or a plain key. Anything else (an
/// option that takes the next word as its value, such as `--comment --get`, which then writes)
/// is not a read.
fn single_config_read(line: &str) -> bool {
    const READS: &[&str] = &["--get", "--get-all", "--get-regexp", "--list", "-l"];
    const FLAGS: &[&str] = &[
        "--global",
        "--system",
        "--local",
        "--worktree",
        "--show-origin",
        "--show-scope",
        "-z",
        "--null",
        "--name-only",
        "--includes",
        "--all",
    ];
    [Dialect::Posix, Dialect::Cmd].into_iter().all(|dialect| {
        let analysis = analyse(line, dialect);
        let [part] = analysis.parts.as_slice() else {
            return false;
        };
        let written = part.text.split_whitespace().next().map(program_of);
        if !analysis.parseable
            || part.dynamic
            || !part.assigned.is_empty()
            || written.as_deref() != Some("git")
            || part.core.len() < 3
            || program_of(&part.core[0]) != "git"
            || unquote(&part.core[1]) != "config"
        {
            return false;
        }
        let mut actions = 0;
        for (at, word) in part.core[2..].iter().enumerate() {
            let word = unquote(word).to_ascii_lowercase();
            let read = READS.contains(&word.as_str())
                || (at == 0 && matches!(word.as_str(), "get" | "list"));
            let key = !word.is_empty()
                && !word.starts_with('-')
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
            if read {
                actions += 1;
            } else if !(key || FLAGS.contains(&word.as_str())) {
                return false;
            }
        }
        actions == 1
    })
}

/// The words of a line that could not be read, as they stand: `git` beside `push` is a guessed
/// push (it asks, it is not refused), and a bypass spelling beside `git` a bypass (`commit` with
/// a `-n` option included).
pub(super) fn words_of_line(line: &str, found: &mut GitUse) {
    let flat: String = line
        .chars()
        .map(|c| match c {
            '"' | '\'' | '\\' | '^' | '`' => ' ',
            '(' | ')' | '{' | '}' | ';' | '|' | '&' | '<' | '>' | '$' | ',' => ' ',
            c => c.to_ascii_lowercase(),
        })
        .collect();
    let words: Vec<&str> = flat.split_whitespace().collect();
    if !words.iter().any(|word| word.contains("git")) {
        return;
    }
    if words.contains(&"push") {
        found.may_push = true;
    }
    let commit = words.contains(&"commit") || words.contains(&"am");
    if words.iter().any(|word| {
        no_verify_option(word)
            || word.contains("hookspath")
            || (commit && short_cluster_has_n(word, &[]))
    }) {
        found.bypasses_hooks = true;
    }
}
