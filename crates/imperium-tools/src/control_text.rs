//! Control characters in a command or a path. A backslash that a model leaves single in JSON
//! makes one out of a Windows path (`\n`, `\t`, `\r`, `\b`, `\f`), and the text is then not what
//! the model meant. Such text is refused before anyone is asked and before anything runs.

use serde_json::Value;

use crate::{Sandbox, ToolError, Workspace};

/// Most characters of the refused text the model is shown.
const SHOWN_CHARS: usize = 300;

/// What reads a command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shell {
    /// `cmd /C`, which takes one line and ends it at the first line break.
    Cmd,
    /// `sh -c`, which runs scripts of several lines.
    Posix,
}

impl Shell {
    /// The platform shell ([`crate::shell`]).
    const HOST: Shell = if cfg!(windows) {
        Shell::Cmd
    } else {
        Shell::Posix
    };
}

/// Refuses `command` when the shell `workspace` runs it in would not read it as meant: for `cmd`
/// any control character but line ends at its end; for `sh` (a remote runtime, a container, any
/// other system) only one inside a Windows path, since a script may have several lines.
pub(crate) fn check_command(workspace: &Workspace, command: &str) -> Result<(), ToolError> {
    let posix =
        workspace.runtime().is_some() || matches!(workspace.sandbox(), Sandbox::Container { .. });
    check_for(if posix { Shell::Posix } else { Shell::HOST }, command)
}

/// [`Workspace::check_command_text`] for a command the platform shell runs outside a workspace.
///
/// # Errors
///
/// [`ToolError::ControlText`], with what was received.
pub fn check_host_command(command: &str) -> Result<(), ToolError> {
    check_for(Shell::HOST, command)
}

fn check_for(shell: Shell, command: &str) -> Result<(), ToolError> {
    let line = command.trim_end_matches(['\r', '\n']);
    let (refused, advice) = match shell {
        Shell::Cmd => (
            line.chars().any(char::is_control),
            " The shell here runs one line: join commands with `&&`.",
        ),
        Shell::Posix => (splits_a_windows_path(&line.replace("\r\n", "\n")), ""),
    };
    if refused {
        return Err(refusal("command", command, advice));
    }
    Ok(())
}

/// Refuses a path that holds a control character, on every system.
pub(crate) fn check_path(path: &str) -> Result<(), ToolError> {
    if path.chars().any(char::is_control) {
        return Err(refusal("path", path, ""));
    }
    Ok(())
}

/// Whether a string anywhere in `value`, keys included, holds a control character.
pub(crate) fn holds_control(value: &Value) -> bool {
    let control = |text: &str| text.chars().any(char::is_control);
    match value {
        Value::String(text) => control(text),
        Value::Array(items) => items.iter().any(holds_control),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| control(key) || holds_control(value)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// Whether a control character directly follows a drive (`D:`) or a segment of a drive path
/// (`D:\Git`). A line break counts only when the next line starts at once with a letter or
/// digit: `if x:` with an indented line after it is a script.
fn splits_a_windows_path(command: &str) -> bool {
    let chars: Vec<char> = command.chars().collect();
    let mut line = 0;
    for (index, &c) in chars.iter().enumerate() {
        if c.is_control() {
            let runs_on = chars.get(index + 1).is_some_and(|c| c.is_alphanumeric());
            if (c != '\n' || runs_on) && ends_in_a_drive_path(&chars[line..index]) {
                return true;
            }
            line = index + 1;
        }
    }
    false
}

/// Whether a drive path runs to the end of `line`: `D:`, `D:\Git`, `--out="D:\My Files`. As `sh`
/// reads it, a space ends the path unless it is quoted or follows a backslash. A quote opened on
/// an earlier line is not known here.
fn ends_in_a_drive_path(line: &[char]) -> bool {
    let mut quote: Option<char> = None;
    // Whether a path is being read, and the quote that ends it (none: an unquoted path).
    let mut open = false;
    let mut end: Option<char> = None;
    for (at, &c) in line.iter().enumerate() {
        let before = at.checked_sub(1).map(|i| line[i]);
        let escaped = before == Some('\\');
        if open {
            open = match end {
                Some(q) => c != q || (q == '"' && escaped),
                None => escaped || !(c.is_whitespace() || "\"'`;|&<>()".contains(c)),
            };
        }
        match quote {
            Some(q) if c == q && !(q == '"' && escaped) => quote = None,
            // Not the apostrophe of a word (`it's`).
            None if matches!(c, '"' | '\'')
                && !escaped
                && !before.is_some_and(char::is_alphanumeric) =>
            {
                quote = Some(c);
            }
            _ => {}
        }
        let two_before = at.checked_sub(2).map(|i| line[i]);
        let drive = c == ':'
            && before.is_some_and(|letter| letter.is_ascii_alphabetic())
            && !two_before.is_some_and(char::is_alphanumeric)
            && line.get(at + 1).is_none_or(|next| *next == '\\');
        if drive && !open {
            open = true;
            end = match two_before {
                Some(q @ ('"' | '\'')) => Some(q),
                _ => quote,
            };
        }
    }
    open
}

fn refusal(what: &str, text: &str, advice: &str) -> ToolError {
    ToolError::ControlText(format!(
        "the {what} holds a control character. In JSON a backslash is written twice (`D:\\\\new`): \
         a single one before n, t, r, b or f makes a control character.{advice} \
         Received: {}",
        visible(text)
    ))
}

/// The start of `text` with each control character named, so it can be seen.
fn visible(text: &str) -> String {
    let mut shown = String::new();
    for c in text.chars().take(SHOWN_CHARS) {
        match c {
            '\n' => shown.push_str("[newline]"),
            '\t' => shown.push_str("[tab]"),
            '\r' => shown.push_str("[carriage return]"),
            '\u{8}' => shown.push_str("[backspace]"),
            '\u{c}' => shown.push_str("[form feed]"),
            c if c.is_control() => shown.push_str(&format!("[U+{:04X}]", u32::from(c))),
            c => shown.push(c),
        }
    }
    if text.chars().nth(SHOWN_CHARS).is_some() {
        shown.push_str("...");
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROLS: [char; 5] = ['\n', '\t', '\r', '\u{8}', '\u{c}'];

    #[test]
    fn cmd_takes_one_line_without_control_characters() {
        for c in CONTROLS {
            for command in [
                format!("echo D:{c}ew"),
                format!("echo one{c}echo two"),
                format!("{c}echo one"),
            ] {
                let refused = check_for(Shell::Cmd, &command).unwrap_err().to_string();
                assert!(!refused.chars().any(char::is_control), "{refused:?}");
                assert!(refused.contains("written twice"), "{refused}");
            }
        }
        for command in ["echo one", "echo one\r\n", "echo one\n\n", r"dir D:\new"] {
            assert_eq!(check_for(Shell::Cmd, command), Ok(()), "{command:?}");
        }
    }

    #[test]
    fn sh_runs_scripts_but_no_split_windows_path() {
        for c in CONTROLS {
            for start in ["echo D:", r"echo D:\Git", "x --out=\"D:\\Git\\a"] {
                let command = format!("{start}{c}ew");
                assert!(check_for(Shell::Posix, &command).is_err(), "{command:?}");
            }
        }
        for command in [
            "cd /tmp\nmake\n",
            "cat <<E\r\nif x:\r\n  y\r\nE\r\n",
            "python3 - <<'E'\nif x:\n\tprint(1)\nE",
            "printf 'a\tb'",
            "grep foo \\\n  bar",
            "curl http://host\nls",
            r"ls D:\new",
        ] {
            assert_eq!(check_for(Shell::Posix, command), Ok(()), "{command:?}");
        }
    }

    #[test]
    fn a_quoted_or_escaped_space_stays_in_the_path() {
        for c in CONTROLS {
            for start in [
                "echo \"D:\\My Files",
                "echo 'D:\\My Files",
                r"echo D:\My\ Files",
                "echo \"D:\\Ann's Files\\a",
                "sh -c 'echo \"D:\\My Files",
                "sh -c \"echo D:\\My Files",
            ] {
                let command = format!("{start}{c}ew");
                assert!(check_for(Shell::Posix, &command).is_err(), "{command:?}");
            }
        }
        for command in [
            "echo \"one two\"\necho 'three four'\necho it's\necho five",
            "ls \"D:\\My Files\"\nls 'D:\\My Files'\nls D:\\My\\ Files; ls\necho done",
            "echo D:\\Git and more\necho done",
            "echo \"\n  D:\\Git\n  \"\necho done",
        ] {
            assert_eq!(check_for(Shell::Posix, command), Ok(()), "{command:?}");
        }
    }

    #[test]
    fn the_refused_text_is_shown_with_its_control_characters_named() {
        let refused = check_path("D:\\Git\new\u{8}\u{1}").unwrap_err().to_string();
        assert!(
            refused.ends_with(r"Received: D:\Git[newline]ew[backspace][U+0001]"),
            "{refused}"
        );
        assert!(refused.starts_with(crate::NOTHING_RAN), "{refused}");
    }
}
