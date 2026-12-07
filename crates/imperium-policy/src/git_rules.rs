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

use crate::rules::reader::{CommandPart, Dialect, analyse, name_of, program_name, unquote};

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
            // `cmd`'s `start [/switches] ["title"] command ...`, or PowerShell's alias of
            // `Start-Process`.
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
        "start-process" | "saps" => scan_words(&start_process_words(args), depth + 1, found),
        "iex" | "invoke-expression" => {
            // PowerShell's `Invoke-Expression [-Command] '<command>'` runs its string.
            let script: Vec<String> = args
                .iter()
                .map(|word| unquote(word))
                .filter(|word| {
                    let lower = word.to_ascii_lowercase();
                    !(lower.len() >= 2 && "-command".starts_with(lower.trim_end_matches(':')))
                })
                .collect();
            scan_line(&script.join(" "), depth + 1, found);
            false
        }
        // Their commands come from elsewhere; what the reader could read of them is scanned as
        // parts of their own.
        "xargs" | "parallel" => true,
        _ => false,
    }
}

/// Aliases a part defines through the environment before its program
/// (`GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=push git p`): one whose value could push is a
/// push that was read. A key or value the line does not spell out is left to
/// [`config_spellings`], which guesses.
fn environment_aliases(part: &CommandPart, found: &mut GitUse) {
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

/// The command `Start-Process` (or its aliases `start` and `saps`) starts, as words: the program
/// (`-FilePath` or the first positional word) followed by its arguments (`-ArgumentList` or the
/// second positional word, a comma list such as `'push','origin'` included). Empty when no
/// program is named.
fn start_process_words(args: &[String]) -> Vec<String> {
    /// Its options that take no value.
    const SWITCHES: &[&str] = &[
        "wait",
        "nonewwindow",
        "passthru",
        "loaduserprofile",
        "usenewenvironment",
        "whatif",
        "confirm",
    ];
    // One value, with the words a comma list runs on to (`'push', 'origin'`).
    let value = |at: usize| -> (Vec<String>, usize) {
        let mut taken = Vec::new();
        let mut at = at;
        while let Some(word) = args.get(at) {
            taken.push(word.clone());
            at += 1;
            if !word.ends_with(',') {
                break;
            }
        }
        (taken, at)
    };
    let mut program: Option<String> = None;
    let mut arguments: Vec<String> = Vec::new();
    let mut positional = 0;
    let mut index = 0;
    while index < args.len() {
        let lower = unquote(&args[index]).to_ascii_lowercase();
        let option = lower
            .strip_prefix('-')
            .filter(|name| name.starts_with(|c: char| c.is_ascii_alphabetic()));
        let Some(option) = option else {
            let (taken, next) = value(index);
            match positional {
                0 => program = taken.first().cloned(),
                1 => arguments.extend(taken),
                _ => {}
            }
            positional += 1;
            index = next;
            continue;
        };
        let (name, glued) = match option.split_once(':') {
            Some((name, glued)) => (name, (!glued.is_empty()).then_some(index)),
            None => (option, None),
        };
        let file_path = "filepath".starts_with(name) || name == "path" || name == "pspath";
        let argument_list = "argumentlist".starts_with(name) || name == "args";
        if file_path || argument_list {
            let (taken, next) = match glued {
                // `-FilePath:git`: the value is the rest of the word.
                Some(at) => {
                    let word = &args[at];
                    let rest = word.split_once(':').map_or("", |(_, rest)| rest);
                    (vec![rest.to_string()], at + 1)
                }
                None => value(index + 1),
            };
            if file_path {
                program = taken.first().cloned();
            } else {
                arguments.extend(taken);
            }
            index = next;
        } else if glued.is_some()
            || (name.len() >= 2 && SWITCHES.iter().any(|switch| switch.starts_with(name)))
        {
            index += 1;
        } else {
            index += 2;
        }
    }
    let Some(program) = program else {
        return Vec::new();
    };
    let mut words = vec![unquote(&program)];
    for argument in &arguments {
        let plain = unquote(argument);
        let plain = plain.trim_start_matches("@(").trim_end_matches(')');
        words.extend(
            plain
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|word| !word.is_empty())
                .map(unquote),
        );
    }
    words
}

/// The GitHub CLI: `gh repo create … --push` pushes the new repository; `gh repo sync` updates a
/// remote branch from another, which is not read further and asks.
fn gh_words(args: &[String], found: &mut GitUse) {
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
fn git_words(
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
/// it runs. A false alarm (a command that merely names the setting beside `git`) only asks; a
/// line that is one `git config` read (`git config --get core.hooksPath`) does not.
fn config_spellings(line: &str, found: &mut GitUse) {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A push the reader read: refused for a subagent.
    fn pushes(line: &str) -> bool {
        scan(line).push
    }

    /// A push only guessed from the words: asks for a subagent.
    fn guessed(line: &str) -> bool {
        let found = scan(line);
        found.may_push && !found.push
    }

    /// Either.
    fn any_push(line: &str) -> bool {
        let found = scan(line);
        found.push || found.may_push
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
            // Global options in the alias, and an alias naming another.
            "git -c \"alias.p=--no-pager push\" p",
            "git -c alias.p='-C dir push' p origin",
            "git -c alias.a=b -c alias.b=push a",
            // Defined from the environment: the value is not known.
            "git --config-env=alias.p=P p",
            "git --config-env alias.p=P status",
            "git config alias.s send-pack",
            "git config alias.h 'http-push x'",
            // Defined through the environment, the value spelled out.
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=push git p",
            "env GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.up 'GIT_CONFIG_VALUE_0=!git push' git up",
        ] {
            assert!(pushes(line), "{line}");
        }
        // An alias that does not push, one that names itself, and a config read.
        for line in [
            "git -c alias.st=status st",
            "git -c alias.p=p p",
            "git config alias.st status",
            "git config --get alias.p",
        ] {
            assert!(!any_push(line), "{line}");
        }
        // Through the environment, an alias that does not push is still only a guess.
        assert!(guessed(
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.st GIT_CONFIG_VALUE_0=status git st"
        ));
        assert!(bypasses("git -c alias.c='--no-pager commit -n' c"));
        assert!(bypasses("git --config-env=core.hooksPath=HOOKS commit"));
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
        // A program built by the shell, beside `push`; a launcher whose words come from
        // elsewhere: only guessed, so a subagent is asked rather than refused.
        for line in [
            "$GIT push",
            "\"$(command -v git)\" push",
            "g=git; $g push",
            "echo push | xargs git",
        ] {
            assert!(guessed(line), "{line}");
        }
        // An unparseable line: the part the reader could read may name the push itself.
        assert!(any_push("git push \"unclosed"));
        for line in ["$GIT status", "echo hello world"] {
            assert!(!any_push(line), "{line}");
        }
    }

    #[test]
    fn a_program_named_by_a_cmd_variable_is_looked_at_as_words() {
        for line in ["%GIT% push", "!GIT! push", "set G=git& %G% push"] {
            assert!(guessed(line), "{line}");
        }
        assert!(bypasses("%GIT% commit --no-verify"));
        assert!(!any_push("%GIT% status"));
    }

    #[test]
    fn a_push_only_guessed_from_words_is_not_taken_as_read() {
        for line in [
            // ANSI-C quoting makes the line unparseable; the message names `push`.
            "git commit -m $'fix push\\n'",
            // Names the settings an alias could be defined through.
            r#"rg -n "GIT_CONFIG|alias\." src"#,
            // An alias whose value the line does not spell out.
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=$V git p",
        ] {
            assert!(guessed(line), "{line}");
        }
        // A line over the reader's limit is not read past it.
        let long = format!("git commit -m '{}' && git push", "x".repeat(10_000));
        assert!(guessed(&long));
    }

    #[test]
    fn a_long_chain_of_launchers_is_read_quickly() {
        for launcher in ["start ", "call ", "start /b "] {
            let line = format!("{}git push", launcher.repeat(200));
            let started = std::time::Instant::now();
            let found = scan(&line);
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "{launcher}"
            );
            assert!(found.push || found.may_push, "{launcher}");
        }
        let line = format!("{}git status", "start ".repeat(200));
        assert_eq!(scan(&line), GitUse::default());
    }

    #[test]
    fn powershell_runs_its_strings_and_started_processes() {
        for line in [
            "iex 'git push'",
            "Invoke-Expression 'git push origin main'",
            "Invoke-Expression -Command 'git push'",
            "powershell -Command \"iex 'git push'\"",
            "pwsh -c \"Invoke-Expression -Command 'git push origin'\"",
            "Start-Process git -ArgumentList 'push','origin'",
            "Start-Process git -ArgumentList 'push', 'origin'",
            "Start-Process -FilePath git -ArgumentList push -Wait",
            "Start-Process -Wait -NoNewWindow git 'push origin'",
            "saps git push",
            "powershell -Command \"Start-Process git -ArgumentList 'push'\"",
            "powershell -Command \"start git -ArgumentList 'push','origin'\"",
        ] {
            assert!(pushes(line), "{line}");
        }
        for line in [
            "iex 'git status'",
            "Start-Process git -ArgumentList 'status'",
            "Start-Process notepad",
        ] {
            assert!(!any_push(line), "{line}");
        }
        assert!(bypasses("iex 'git commit --no-verify -m x'"));
        assert!(bypasses(
            "Start-Process git -ArgumentList 'commit','--no-verify'"
        ));
    }

    #[test]
    fn the_github_cli_pushes_with_repo_create_and_asks_with_repo_sync() {
        for line in [
            "gh repo create my-repo --public --source=. --push",
            "gh repo create --private --source . --remote origin --push",
            "gh repo create x --source=. --push=1",
            "gh repo create x --source=. --push=t",
            "gh repo create x --source=. --push=true",
            "gh.exe repo create x --source=. --push",
        ] {
            assert!(pushes(line), "{line}");
        }
        for line in ["gh repo sync", "gh repo sync owner/fork --branch main"] {
            assert!(guessed(line), "{line}");
        }
        for line in [
            "gh repo create x --public",
            "gh repo create x --push=false",
            "gh pr list",
            "gh repo view",
        ] {
            assert!(!any_push(line), "{line}");
        }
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
            "git pull --no-verify",
            "git pull --rebase --no-verify origin main",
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
            "git pull -n",
            "git pull --no-verify-signatures",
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
    fn reading_the_hooks_path_alone_does_not_ask() {
        for line in [
            "git config --get core.hooksPath",
            "git config --global --get core.hooksPath",
            "git config get core.hooksPath",
            "git config get --show-origin core.hooksPath",
            "git config --list",
        ] {
            assert!(!bypasses(line), "{line}");
        }
        for line in [
            // `--comment` takes `--get` as its value: this writes the setting.
            "git config --comment --get core.hooksPath /dev/null",
            "git config --comm --get core.hooksPath /dev/null",
            "git config --get core.hooksPath /dev/null",
            "git config --get --get-all core.hooksPath",
            "git config --type=path --get core.hooksPath",
            "git config --get core.hooksPath && git -c core.hooksPath=x commit",
            "git config --get core.hooksPath; git commit -m x",
            "git config --unset core.hooksPath",
            "git config core.hooksPath x",
            "env GIT_CONFIG_PARAMETERS=x git config --get core.hooksPath",
            "git -c core.hooksPath=x config --get core.hooksPath",
        ] {
            assert!(bypasses(line), "{line}");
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
        assert!(any_push(&line), "{line}");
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
