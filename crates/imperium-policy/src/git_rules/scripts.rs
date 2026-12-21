//! The shell strings the git rules read again: `sh -c`, `cmd /c`, PowerShell and `Start-Process`.

use crate::rules::reader::unquote;

/// The script a `sh -c` style shell runs.
pub(super) fn shell_script(args: &[String]) -> Option<String> {
    let at = args
        .iter()
        .position(|word| word.starts_with('-') && !word.starts_with("--") && word.contains('c'))?;
    args.get(at + 1).map(|script| unquote(script))
}

/// The command string of `cmd /c …` (the switch may be glued to the command: `/crm`), with the
/// words after it.
pub(super) fn cmd_script(args: &[String]) -> Option<String> {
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

/// What `powershell`/`pwsh` was asked to run.
pub(super) enum Script {
    Text(String),
    /// `-EncodedCommand`: cannot be read.
    Unreadable,
    /// A script file, standard input or nothing.
    None,
}

/// What `powershell`/`pwsh` runs, as the floor reads its arguments elsewhere
/// (`-Command`, an abbreviation of it, or the words after the options).
pub(super) fn powershell_script(args: &[String]) -> Script {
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
pub(super) fn start_process_words(args: &[String]) -> Vec<String> {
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

/// The command `wsl [-d distro] [-u user] [--cd dir] [-e|--] command ...` runs: the words after
/// its options.
pub(super) fn wsl_command(args: &[String]) -> &[String] {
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
    args.get(at..).unwrap_or_default()
}

/// The command string PowerShell's `Invoke-Expression [-Command] '<command>'` runs.
pub(super) fn iex_script(args: &[String]) -> String {
    let script: Vec<String> = args
        .iter()
        .map(|word| unquote(word))
        .filter(|word| {
            let lower = word.to_ascii_lowercase();
            !(lower.len() >= 2 && "-command".starts_with(lower.trim_end_matches(':')))
        })
        .collect();
    script.join(" ")
}
