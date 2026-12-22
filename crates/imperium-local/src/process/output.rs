//! What is told of a model server's start: its command line for the log, without the secrets in
//! it, and the end of what it printed.

use std::path::Path;

/// How much of the end of a server's log is read for the cause of a failed load.
const TAIL_BYTES: u64 = 64 * 1024;
/// The last lines of a server's output given with a failed load, and the most characters of each.
const LAST_LINES: usize = 6;
const LINE_CHARS: usize = 200;
/// What stands for a secret.
const HIDDEN: &str = "***";

/// A server's command line as it is logged, and the secrets left out of it.
pub(super) struct CommandLine {
    pub(super) shown: String,
    secrets: Vec<String>,
}

impl CommandLine {
    pub(super) fn of(program: &Path, args: &[String]) -> Self {
        let mut shown = vec![quoted(&program.display().to_string())];
        let mut secrets = Vec::new();
        let mut value_is_secret = false;
        for arg in args {
            if std::mem::take(&mut value_is_secret) {
                keep_secret(&mut secrets, arg);
                shown.push(HIDDEN.to_string());
                continue;
            }
            match arg.split_once('=') {
                Some((name, value)) if names_a_secret(name) => {
                    keep_secret(&mut secrets, value);
                    shown.push(format!("{name}={HIDDEN}"));
                }
                Some(_) => shown.push(quoted(arg)),
                None => {
                    value_is_secret = arg.starts_with('-') && names_a_secret(arg);
                    shown.push(quoted(arg));
                }
            }
        }
        CommandLine {
            shown: shown.join(" "),
            secrets,
        }
    }

    /// `text` with the secrets of the command line taken out.
    fn redact(&self, text: &str) -> String {
        self.secrets.iter().fold(text.to_string(), |text, secret| {
            text.replace(secret.as_str(), HIDDEN)
        })
    }

    /// The end of the server log at `path`, without the secrets; empty when it cannot be read.
    pub(super) fn log_end(&self, path: &Path) -> String {
        self.redact(&read_end(path).unwrap_or_default())
    }
}

/// Whether the value of the flag or variable `name` is a secret: `--api-key`, `--hf-token`
/// (`-hft`), `HF_TOKEN` and the like.
fn names_a_secret(name: &str) -> bool {
    let name = name
        .trim_start_matches('-')
        .to_ascii_lowercase()
        .replace('_', "-");
    name == "hft"
        || ["api-key", "token", "password", "secret"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// Keeps `value`, and each key of a comma-separated list of them (`--api-key a,b`), the longest
/// first so a part never leaves the rest of a longer one behind.
fn keep_secret(secrets: &mut Vec<String>, value: &str) {
    secrets.extend(
        std::iter::once(value)
            .chain(value.split(','))
            .filter(|part| !part.is_empty())
            .map(str::to_string),
    );
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    secrets.dedup();
}

fn quoted(arg: &str) -> String {
    if arg.is_empty() || arg.contains(char::is_whitespace) {
        format!("\"{arg}\"")
    } else {
        arg.to_string()
    }
}

fn read_end(path: &Path) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL_BYTES)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The last lines of `log` on one line, to go in an error; empty when it has none.
pub(super) fn last_lines(log: &str) -> String {
    let lines: Vec<String> = log
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(LAST_LINES)
        .map(|line| line.chars().take(LINE_CHARS).collect())
        .collect();
    lines.into_iter().rev().collect::<Vec<_>>().join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: &[&str]) -> CommandLine {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        CommandLine::of(Path::new("llama-server"), &args)
    }

    #[test]
    fn the_command_line_is_shown_without_its_secrets() {
        let line = line(&[
            "--model",
            "my models/m.gguf",
            "--api-key",
            "key-one,key-two",
            "--hf-token=tok-three",
            "-e",
            "HF_TOKEN=tok-four",
            "--api-key-file",
            "keys.txt",
            "--image-min-tokens",
            "64",
        ]);
        assert_eq!(
            line.shown,
            "llama-server --model \"my models/m.gguf\" --api-key *** --hf-token=*** -e \
             HF_TOKEN=*** --api-key-file keys.txt --image-min-tokens 64"
        );
        assert_eq!(
            line.redact("key-two and key-one,key-two, tok-three, tok-four"),
            "*** and ***, ***, ***"
        );
    }

    #[test]
    fn the_last_lines_are_kept_in_order() {
        let log = (1..=9).map(|n| format!("line {n}\n\n")).collect::<String>();
        assert_eq!(
            last_lines(&log),
            "line 4 | line 5 | line 6 | line 7 | line 8 | line 9"
        );
        assert_eq!(last_lines("\n \n"), "");
        assert_eq!(last_lines(&"x".repeat(500)).len(), LINE_CHARS);
    }
}
