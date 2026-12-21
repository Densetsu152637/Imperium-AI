//! `git` and `gh` themselves: global options, aliases, subcommands that push or skip a hook.

use super::{GitUse, MAX_DEPTH, scan_line};
use crate::rules::reader::{CommandPart, unquote};

/// Aliases a part defines through the environment before its program
/// (`GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=push git p`): one whose value could push is a
/// push that was read. A key or value the line does not spell out is left to
/// [`config_spellings`], which guesses.
pub(super) fn environment_aliases(part: &CommandPart, found: &mut GitUse) {
    let Some(program) = part.core.first() else {
        return;
    };
    let mut keys: Vec<(String, String)> = Vec::new();
    let mut values: Vec<(String, String)> = Vec::new();
    for word in part.text.split_whitespace() {
        if word == program.as_str() {
            break;
        }
        // The text is split at every space, quoted ones included: each piece is unquoted alone.
        let word = unquote(word);
        let Some((name, value)) = word.split_once('=') else {
            continue;
        };
        if let Some(index) = name.strip_prefix("GIT_CONFIG_KEY_") {
            keys.push((index.to_string(), value.to_ascii_lowercase()));
        } else if let Some(index) = name.strip_prefix("GIT_CONFIG_VALUE_") {
            values.push((index.to_string(), value.to_string()));
        }
    }
    for (index, key) in &keys {
        if key.starts_with("alias.")
            && values
                .iter()
                .any(|(at, value)| at == index && alias_could_push(value))
        {
            found.push = true;
        }
    }
}

/// The GitHub CLI: `gh repo create … --push` pushes the new repository; `gh repo sync` updates a
/// remote branch from another, which is not read further and asks.
pub(super) fn gh_words(args: &[String], found: &mut GitUse) {
    let words: Vec<String> = args
        .iter()
        .map(|word| unquote(word).to_ascii_lowercase())
        .collect();
    let mut commands = words.iter().filter(|word| !word.starts_with('-'));
    match (
        commands.next().map(String::as_str),
        commands.next().map(String::as_str),
    ) {
        (Some("repo"), Some("create"))
            if words.iter().any(|word| {
                matches!(
                    word.as_str(),
                    "--push" | "--push=1" | "--push=t" | "--push=true"
                )
            }) =>
        {
            found.push = true;
        }
        (Some("repo"), Some("sync")) => found.may_push = true,
        _ => {}
    }
}

/// Reads `git`'s words: global options skipped, an `-c alias.x=…` followed (with the aliases
/// `inherited` from the command an alias expanded from), then the subcommand. Whether the line
/// must be looked at as a whole (no subcommand, or aliases nested deeper than is read).
pub(super) fn git_words(
    args: &[String],
    depth: usize,
    inherited: &[(String, String)],
    found: &mut GitUse,
) -> bool {
    if depth > MAX_DEPTH {
        return true;
    }
    let mut aliases: Vec<(String, String)> = inherited.to_vec();
    let mut index = 0;
    while let Some(word) = args.get(index) {
        let word = unquote(word);
        match word.as_str() {
            "-c" => {
                if let Some(setting) = args.get(index + 1) {
                    let setting = unquote(setting);
                    let lower = setting.to_ascii_lowercase();
                    if lower.starts_with("core.hookspath") {
                        found.bypasses_hooks = true;
                    }
                    if lower.starts_with("alias.")
                        && let Some((key, value)) = setting.split_once('=')
                    {
                        aliases.push((key[6..].to_ascii_lowercase(), value.to_string()));
                    }
                }
                index += 2;
            }
            "--config-env" => {
                if let Some(setting) = args.get(index + 1) {
                    config_env(&unquote(setting), found);
                }
                index += 2;
            }
            "-C" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix"
            | "--attr-source" => index += 2,
            word if word.starts_with('-') => {
                if let Some(setting) = word.strip_prefix("--config-env=") {
                    config_env(setting, found);
                }
                index += 1;
            }
            _ => break,
        }
    }
    let Some(subcommand) = args.get(index) else {
        // `xargs git` and the like: the subcommand comes from elsewhere.
        return true;
    };
    let subcommand = unquote(subcommand).to_ascii_lowercase();
    let rest = &args[index + 1..];
    // The last definition of a name is the one git uses.
    if let Some((_, value)) = aliases.iter().rev().find(|(name, _)| *name == subcommand) {
        // An alias that starts with `!` runs a shell command; otherwise it is git's words again,
        // global options included (`-c alias.p='--no-pager push'`).
        if let Some(command) = value.trim().strip_prefix('!') {
            let line = format!("{command} {}", rest.join(" "));
            scan_line(&line, depth + 1, found);
            return false;
        }
        let mut expanded: Vec<String> = value.split_whitespace().map(str::to_string).collect();
        expanded.extend(rest.iter().cloned());
        // git does not expand an alias inside itself.
        let others: Vec<(String, String)> = aliases
            .iter()
            .filter(|(name, _)| *name != subcommand)
            .cloned()
            .collect();
        return git_words(&expanded, depth + 1, &others, found);
    }
    git_subcommand(&subcommand, rest, found);
    false
}

/// A `--config-env=<name>=<variable>` setting: its value comes from the environment, so a
/// `core.hooksPath` override is a bypass and an alias could push.
fn config_env(setting: &str, found: &mut GitUse) {
    let lower = setting.to_ascii_lowercase();
    if lower.starts_with("core.hookspath") {
        found.bypasses_hooks = true;
    }
    if lower.starts_with("alias.") {
        found.push = true;
    }
}

/// Whether an alias's value (`git config alias.p <value>`) could push: it names `push`,
/// `send-pack` or `http-push`, or runs a shell (`!…`).
fn alias_could_push(value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    value.starts_with('!')
        || value
            .split_whitespace()
            .any(|word| matches!(word, "push" | "send-pack" | "http-push"))
}

/// A git subcommand with its arguments: whether it pushes or skips a hook.
pub(super) fn git_subcommand(subcommand: &str, rest: &[String], found: &mut GitUse) {
    let sub = subcommand.to_ascii_lowercase();
    let words: Vec<String> = rest.iter().map(|word| unquote(word)).collect();
    match sub.as_str() {
        "push" | "send-pack" | "http-push" => found.push = true,
        "subtree" => {
            if words
                .iter()
                .find(|word| !word.starts_with('-'))
                .map(String::as_str)
                == Some("push")
            {
                found.push = true;
            }
        }
        "svn" => {
            if words.iter().any(|word| word == "dcommit") {
                found.push = true;
            }
        }
        "config" => {
            // `git config alias.p push` (or `'!…'`) defines a command a later `git p` runs
            // unseen: for a subagent that is a push.
            if let Some(at) = words
                .iter()
                .position(|word| word.to_ascii_lowercase().starts_with("alias."))
                && alias_could_push(&words[at + 1..].join(" "))
            {
                found.push = true;
            }
        }
        _ => {}
    }
    if skips_hook(&sub, &words) {
        found.bypasses_hooks = true;
    }
}

/// `--no-verify` (also abbreviated, as git accepts it) on `commit`, `push`, `merge`, `pull`, `am`
/// and `rebase`, and `-n` on `commit` and `am`, where it means the same (on `pull` `-n` is
/// `--no-stat`). The word after an option that takes a value (`-m -n`, `--message -n`) is that
/// value, not an option.
fn skips_hook(subcommand: &str, words: &[String]) -> bool {
    let value_letters: &[char] = match subcommand {
        "commit" => &['m', 'F', 'C', 'c', 't', 'u', 'S'],
        "am" => &['p', 'C'],
        "push" | "merge" | "pull" | "rebase" => &[],
        _ => return false,
    };
    let short_n = matches!(subcommand, "commit" | "am");
    let mut index = 0;
    while let Some(word) = words.get(index) {
        if word == "--" {
            return false;
        }
        if no_verify_option(word) || (short_n && short_cluster_has_n(word, value_letters)) {
            return true;
        }
        // An option that takes the next word as its value.
        let takes_next = matches!(
            word.as_str(),
            "--message" | "--file" | "--author" | "--date" | "--template" | "--reuse-message"
        ) || (!word.starts_with("--")
            && word.len() > 1
            && word.starts_with('-')
            && word
                .chars()
                .last()
                .is_some_and(|last| value_letters.contains(&last)));
        index += if takes_next { 2 } else { 1 };
    }
    false
}

/// `--no-verify`, or an abbreviation git still reads as it (`--no-ver`).
pub(super) fn no_verify_option(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    let option = lower.split('=').next().unwrap_or(&lower);
    option.len() >= 6 && option.starts_with("--no-v") && "--no-verify".starts_with(option)
}

/// Whether a cluster of short options (`-nm`, `-anm`) holds `n` before a letter that takes the
/// rest of the word as its value (`-mn` is the message `n`).
pub(super) fn short_cluster_has_n(word: &str, value_letters: &[char]) -> bool {
    let Some(cluster) = word.strip_prefix('-') else {
        return false;
    };
    if cluster.starts_with('-') {
        return false;
    }
    for letter in cluster.chars() {
        if letter == 'n' {
            return true;
        }
        if value_letters.contains(&letter) {
            return false;
        }
    }
    false
}
