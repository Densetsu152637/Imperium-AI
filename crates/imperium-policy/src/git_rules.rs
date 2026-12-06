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
//! The result only ever makes a call stricter: a push is refused for a subagent, a hook bypass
//! asks. It never feeds an allow, so a spelling that is read wrongly can ask once too often but
//! cannot open anything. Where a line cannot be read (an unparseable line, a program named by a
//! variable, an encoded PowerShell command, a launcher whose words come from elsewhere) the
//! words of the whole line are looked at instead: `git` and `push` together count as a push, and
//! a bypass spelling beside `git` as a bypass. As with the rest of the floor this is a guard
//! against an agent's mistakes, not a boundary: a script or a program that pushes itself is not
//! seen.

use crate::rules::reader::{Dialect, analyse, name_of, program_name, unquote};

/// How deep a shell string inside a shell string is read.
const MAX_DEPTH: usize = 3;

/// What a command line does with git that the git rules care about.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GitUse {
    /// Some command pushes: `git push` in any spelling, `git send-pack`, `git subtree push`,
    /// `git svn dcommit`, or defines an alias that could.
    pub(crate) push: bool,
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
/// command, `git` without a subcommand); the whole line's words are then looked at.
fn scan_words(words: &[String], depth: usize, found: &mut GitUse) -> bool {
    let Some(first) = words.first() else {
        return false;
    };
    let name = program_of(first);
    let args = &words[1..];
    match name.as_str() {
        "git" => git_words(args, depth, found),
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
        "wsl" => {
            // `wsl [-d distro] [-u user] [--cd dir] [-e|--] command ...`.
            let mut at = 0;
            while let Some(word) = args.get(at) {
                match word.as_str() {
                    "-d" | "-u" | "--distribution" | "--user" | "--cd" => at += 2,
                    "-e" | "--exec" | "--" => {
                        at += 1;
                        break;
                    }
                    word if word.starts_with('-') => at += 1,
                    _ => break,
                }
            }
            scan_words(args.get(at..).unwrap_or_default(), depth + 1, found)
        }
        "call" => scan_words(args, depth + 1, found),
        "start" => {
            // `start [/switches] ["title"] command ...`.
            let rest: Vec<String> = args
                .iter()
                .skip_while(|word| word.starts_with('/'))
                .cloned()
                .collect();
            let plain = scan_words(&rest, depth + 1, found);
            plain | scan_words(rest.get(1..).unwrap_or_default(), depth + 1, found)
        }
        // Their commands come from elsewhere; what the reader could read of them is scanned as
        // parts of their own.
        "xargs" | "parallel" => true,
        _ => false,
    }
}

/// The script a `sh -c` style shell runs.
fn shell_script(args: &[String]) -> Option<String> {
    let at = args
        .iter()
        .position(|word| word.starts_with('-') && !word.starts_with("--") && word.contains('c'))?;
    args.get(at + 1).map(|script| unquote(script))
}

/// The command string of `cmd /c …` (the switch may be glued to the command: `/crm`), with the
/// words after it.
fn cmd_script(args: &[String]) -> Option<String> {
    let at = args.iter().position(|word| {
        let word = word.to_ascii_lowercase();
        word.starts_with("/c") || word.starts_with("/k") || word.starts_with("/r")
    })?;
    let mut script = args[at][2..].to_string();
    script.push(' ');
    script.push_str(&args[at + 1..].join(" "));
    Some(unquote_whole(&script))
}

/// A command string that is wholly quoted (`cmd /c "git push"`) without the quotes.
fn unquote_whole(script: &str) -> String {
    let trimmed = script.trim();
    for quote in ['"', '\''] {
        if trimmed.len() >= 2 && trimmed.starts_with(quote) && trimmed.ends_with(quote) {
            return trimmed[1..trimmed.len() - 1].to_string();
        }
    }
    trimmed.to_string()
}

enum Script {
    Text(String),
    /// `-EncodedCommand`: cannot be read.
    Unreadable,
    /// A script file, standard input or nothing.
    None,
}

/// What `powershell`/`pwsh` runs, as the floor reads its arguments elsewhere
/// (`-Command`, an abbreviation of it, or the words after the options).
fn powershell_script(args: &[String]) -> Script {
    /// Options followed by a value.
    const VALUED: &[&str] = &[
        "-executionpolicy",
        "-ep",
        "-ex",
        "-windowstyle",
        "-w",
        "-inputformat",
        "-if",
        "-outputformat",
        "-of",
        "-o",
        "-version",
        "-v",
        "-psconsolefile",
        "-configurationname",
        "-workingdirectory",
        "-wd",
        "-settingsfile",
    ];
    let mut index = 0;
    while let Some(word) = args.get(index) {
        let lower = unquote(word).to_ascii_lowercase();
        if !lower.starts_with('-') {
            break;
        }
        if lower == "-c" || (lower.len() >= 4 && "-command".starts_with(&lower)) {
            let rest = &args[index + 1..];
            return match rest.first() {
                Some(first) if first != "-" => Script::Text(unquote_whole(&rest.join(" "))),
                _ => Script::None,
            };
        }
        if lower == "-e"
            || lower == "-ec"
            || (lower.len() >= 3 && "-encodedcommand".starts_with(&lower))
        {
            return Script::Unreadable;
        }
        if lower == "-f" || (lower.len() >= 3 && "-file".starts_with(&lower)) {
            return Script::None;
        }
        index += if VALUED.contains(&lower.as_str()) {
            2
        } else {
            1
        };
    }
    match args.get(index..) {
        Some(rest) if !rest.is_empty() => Script::Text(unquote_whole(&rest.join(" "))),
        _ => Script::None,
    }
}

/// Reads `git`'s words: global options skipped, an `-c alias.x=…` followed, then the
/// subcommand. Whether the line must be looked at as a whole (no subcommand, or an alias that
/// runs a shell).
fn git_words(args: &[String], depth: usize, found: &mut GitUse) -> bool {
    let mut aliases: Vec<(String, String)> = Vec::new();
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
            "-C" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env"
            | "--super-prefix" | "--attr-source" => index += 2,
            word if word.starts_with('-') => {
                if word
                    .to_ascii_lowercase()
                    .starts_with("--config-env=core.hookspath")
                {
                    found.bypasses_hooks = true;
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
    let subcommand = unquote(subcommand);
    let rest = &args[index + 1..];
    if let Some((_, value)) = aliases
        .iter()
        .find(|(name, _)| *name == subcommand.to_ascii_lowercase())
    {
        // An alias that starts with `!` runs a shell command; otherwise it names a git command
        // with arguments of its own.
        if let Some(command) = value.trim().strip_prefix('!') {
            let line = format!("{command} {}", rest.join(" "));
            scan_line(&line, depth + 1, found);
        } else {
            let mut expanded: Vec<String> = value.split_whitespace().map(str::to_string).collect();
            expanded.extend(rest.iter().cloned());
            if let Some((first, tail)) = expanded.split_first() {
                git_subcommand(&unquote(first), tail, found);
            }
        }
        return false;
    }
    git_subcommand(&subcommand, rest, found);
    false
}

/// A git subcommand with its arguments: whether it pushes or skips a hook.
fn git_subcommand(subcommand: &str, rest: &[String], found: &mut GitUse) {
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
            {
                let value = words[at + 1..].join(" ").to_ascii_lowercase();
                if value.starts_with('!') || value.split_whitespace().any(|word| word == "push") {
                    found.push = true;
                }
            }
        }
        _ => {}
    }
    if skips_hook(&sub, &words) {
        found.bypasses_hooks = true;
    }
}

/// `--no-verify` (also abbreviated, as git accepts it) on `commit`, `push`, `merge`, `am` and
/// `rebase`, and `-n` on `commit` and `am`, where it means the same. The word after an option
/// that takes a value (`-m -n`, `--message -n`) is that value, not an option.
fn skips_hook(subcommand: &str, words: &[String]) -> bool {
    let value_letters: &[char] = match subcommand {
        "commit" => &['m', 'F', 'C', 'c', 't', 'u', 'S'],
        "am" => &['p', 'C'],
        "push" | "merge" | "rebase" => &[],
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
fn no_verify_option(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    let option = lower.split('=').next().unwrap_or(&lower);
    option.len() >= 6 && option.starts_with("--no-v") && "--no-verify".starts_with(option)
}

/// Whether a cluster of short options (`-nm`, `-anm`) holds `n` before a letter that takes the
/// rest of the word as its value (`-mn` is the message `n`).
fn short_cluster_has_n(word: &str, value_letters: &[char]) -> bool {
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

/// Spellings of the two settings that do not depend on how the command was read: a
/// `core.hooksPath` override (`-c`, `--config-env`, `git config`, `GIT_CONFIG_*` and
/// `GIT_CONFIG_PARAMETERS` in the environment) and an alias set through the environment. The
/// line is looked at with its quotes, escapes and `^` removed, so `core.hooks""Path` is read as
/// it runs. A false alarm (a command that merely names the setting beside `git`) only asks.
fn config_spellings(line: &str, found: &mut GitUse) {
    let flat: String = line
        .chars()
        .filter(|c| !matches!(c, '"' | '\'' | '\\' | '^' | '`'))
        .collect::<String>()
        .to_ascii_lowercase();
    if !flat.contains("git") {
        return;
    }
    if flat.contains("hookspath") || flat.contains("core.hook") {
        found.bypasses_hooks = true;
    }
    if flat.contains("git_config") && flat.contains("alias.") {
        found.push = true;
    }
}

/// The words of a line that could not be read, as they stand: `git` beside `push` is a push,
/// and a bypass spelling beside `git` a bypass (`commit` with a `-n` option included).
fn words_of_line(line: &str, found: &mut GitUse) {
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
        found.push = true;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn pushes(line: &str) -> bool {
        scan(line).push
    }

    fn bypasses(line: &str) -> bool {
        scan(line).bypasses_hooks
    }

    #[test]
    fn a_push_is_seen_in_every_spelling() {
        for line in [
            "git push",
            "git push origin main",
            "git -C ../repo push",
            "git -C \"my repo\" push origin HEAD",
            "git --git-dir=.git --work-tree=. push",
            "git --git-dir .git push",
            "git -c user.name=x push",
            "git --no-pager push",
            "git -c core.autocrlf=false -C dir push --force",
            "GIT_TERMINAL_PROMPT=0 git push",
            "env GIT_TERMINAL_PROMPT=0 git push",
            "env -i git push",
            "env -S 'git push origin main'",
            "sudo git push",
            "nice -n 5 git push",
            "timeout 30 git push",
            "time git push",
            "command git push",
            "exec git push",
            "nohup git push",
            "sh -c 'git push'",
            "bash -c \"git push origin main\"",
            "bash -lc 'cd x && git push'",
            "sh -c \"sh -c 'git push'\"",
            "eval 'git push'",
            "cmd /c git push",
            "cmd /c \"git push\"",
            "cmd /C git -C dir push",
            "cmd.exe /d /c git push",
            "powershell -Command git push",
            "powershell -NoProfile -Command \"git push\"",
            "pwsh -c 'git push'",
            "pwsh git push",
            "powershell -ExecutionPolicy Bypass -Command \"git push\"",
            "& git push",
            "git.exe push",
            "\"C:\\Program Files\\Git\\bin\\git.exe\" push",
            "/usr/bin/git push",
            "GIT push",
            "echo ok && git push",
            "git status; git push",
            "(git push)",
            "x=$(git push)",
            "find . -maxdepth 0 -exec git push \\;",
            "xargs git push",
            "echo push | xargs git",
            "wsl git push",
            "wsl -d Ubuntu -e git push",
            "start /b git push",
            "call git push",
            "su -c 'git push' user",
            "git-push",
            "git send-pack origin main",
            "git subtree push --prefix=x origin main",
            "git svn dcommit",
        ] {
            assert!(pushes(line), "{line}");
        }
    }

    #[test]
    fn a_push_through_an_alias_is_seen() {
        for line in [
            "git -c alias.p=push p",
            "git -c alias.p='push origin' p",
            "git -c alias.up=\"!git push\" up",
            "git -c \"alias.up=!git push\" up",
            "git -C dir -c alias.p=push p origin",
            "git config alias.p push",
            "git config --global alias.p 'push origin'",
            "git config alias.up '!git push'",
            "git config alias.up '!sh -c something'",
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=push git p",
        ] {
            assert!(pushes(line), "{line}");
        }
        // An alias that does not push, and a config read.
        for line in [
            "git -c alias.st=status st",
            "git config alias.st status",
            "git config --get alias.p",
        ] {
            assert!(!pushes(line), "{line}");
        }
    }

    #[test]
    fn other_git_commands_do_not_push() {
        for line in [
            "git status",
            "git commit -m 'push the button'",
            "git log --oneline",
            "git fetch origin",
            "git pull",
            "git remote -v",
            "git branch -a",
            "git -C dir status",
            "echo git push",
            "cargo test --push",
            "pushd x",
            "grep push file.rs",
            "git stash push -m x",
        ] {
            // `echo git push` and `git stash push` are the cases a line read as words only
            // could confuse; the reader names the program, so they are not seen as pushes.
            assert!(!pushes(line), "{line}");
        }
    }

    #[test]
    fn a_line_that_cannot_be_read_is_looked_at_as_words() {
        // A program built by the shell, beside `push`; an unparseable line.
        assert!(pushes("$GIT push"));
        assert!(pushes("git push \"unclosed"));
        assert!(pushes("\"$(command -v git)\" push"));
        assert!(pushes("g=git; $g push"));
        assert!(!pushes("$GIT status"));
        assert!(!pushes("echo hello world"));
    }

    #[test]
    fn hook_bypasses_are_seen_in_every_spelling() {
        for line in [
            "git commit --no-verify",
            "git commit --no-verify -m x",
            "git commit -m x --no-verify",
            "git commit --no-ver -m x",
            "git commit -n -m x",
            "git commit -nm x",
            "git commit -anm x",
            "git commit -a -n",
            "git -C dir commit -n",
            "git -c user.name=x commit -n",
            "git push --no-verify",
            "git push origin main --no-verify",
            "git merge --no-verify topic",
            "git am --no-verify x.patch",
            "git am -n x.patch",
            "git rebase --no-verify main",
            "git -c core.hooksPath=x commit",
            "git -c core.hookspath=/dev/null commit -m x",
            "git -c CORE.HOOKSPATH=x commit",
            "git -c \"core.hooksPath=x\" commit",
            "git -c core.hooks\"\"Path=x commit",
            "git --config-env=core.hooksPath=HOOKS commit",
            "git config core.hooksPath /tmp/hooks",
            "git config --global core.hooksPath .githooks",
            "git config --unset core.hooksPath",
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.hooksPath GIT_CONFIG_VALUE_0=x git commit",
            "env GIT_CONFIG_PARAMETERS=\"'core.hookspath'='x'\" git commit",
            "env git commit --no-verify",
            "sudo git commit -n",
            "sh -c 'git commit --no-verify -m x'",
            "bash -lc \"git commit -n -m x\"",
            "cmd /c git commit --no-verify -m x",
            "cmd /c git -c core.hooksPath=x commit",
            "powershell -Command \"git commit -n -m x\"",
            "pwsh -c 'git push --no-verify'",
            "git -c alias.c='commit -n' c",
            "git.exe commit --no-verify",
            "$GIT commit --no-verify",
            "xargs git commit --no-verify",
        ] {
            assert!(bypasses(line), "{line}");
        }
    }

    #[test]
    fn other_commits_do_not_bypass_a_hook() {
        for line in [
            "git commit -m x",
            "git commit -am 'no verify'",
            "git commit -m -n",
            "git commit -mn",
            "git commit --amend --no-edit",
            "git commit --no-gpg-sign -m x",
            "git push",
            "git push -n",
            "git push --dry-run",
            "git merge -n topic",
            "git rebase -n main",
            "git status -n",
            "git -c user.name=x commit -m x",
            "git config user.name x",
            "git log --grep=--no-verify",
            "echo --no-verify",
            "echo core.hooksPath",
            "cargo test -n",
        ] {
            assert!(!bypasses(line), "{line}");
        }
    }

    #[test]
    fn a_line_nested_deeper_than_is_read_is_looked_at_as_words() {
        let nest = |inner: &str| {
            let mut line = inner.to_string();
            for _ in 0..7 {
                line = format!("sh -c '{}'", line.replace('\'', r"'\''"));
            }
            line
        };
        let line = nest("git push");
        assert!(pushes(&line), "{line}");
        let line = nest("git commit --no-verify");
        assert!(bypasses(&line), "{line}");
    }

    #[test]
    fn a_commit_message_that_names_the_words_is_not_a_push_or_a_bypass() {
        for line in [
            "git commit -m \"fix: push handler (retry!)\"",
            "git commit -m \"never use --no-verify or push 100%\"",
            "git commit -F msg.txt",
        ] {
            assert!(!pushes(line), "{line}");
            assert!(!bypasses(line), "{line}");
        }
    }
}
