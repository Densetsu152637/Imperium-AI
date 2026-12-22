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

/// The flags that take a secret and that vLLM's argparse also accepts abbreviated.
const SECRET_FLAGS: [&str; 2] = ["api-key", "hf-token"];

/// What is done with the arguments that are not the name of a secret themselves.
#[derive(Clone, Copy)]
enum Values {
    Shown,
    /// Right after a secret's flag: this one is its value.
    FirstHidden,
    /// Further values of a secret's flag, up to the next flag: vLLM's `--api-key` takes several.
    Hidden,
}

/// A server's command line as it is logged, and the secrets left out of it.
pub(super) struct CommandLine {
    pub(super) shown: String,
    secrets: Vec<String>,
}

impl CommandLine {
    pub(super) fn of(program: &Path, args: &[String]) -> Self {
        let mut shown = vec![quoted(&program.display().to_string())];
        let mut secrets = Vec::new();
        let mut values = Values::Shown;
        for arg in args {
            let is_flag = arg.starts_with('-');
            // llama.cpp takes whatever follows the flag as its value, a dash in front or not.
            let hidden = match values {
                Values::Shown => false,
                Values::FirstHidden => true,
                Values::Hidden => !is_flag,
            };
            // `--flag=value` and `NAME=value`, or a flag and its value in one argument by mistake.
            let end = arg.find(|c: char| c == '=' || (is_flag && c.is_whitespace()));
            let (name, value) = arg.split_at(end.unwrap_or(arg.len()));
            if names_a_secret(name) && (is_flag || (end.is_some() && !hidden)) {
                if let Some(separator) = value.chars().next() {
                    keep_secret(&mut secrets, &value[separator.len_utf8()..]);
                    shown.push(format!("{name}{separator}{HIDDEN}"));
                } else {
                    shown.push(quoted(arg));
                }
                values = match (is_flag, end) {
                    (true, None) => Values::FirstHidden,
                    (true, Some(_)) => Values::Hidden,
                    (false, _) => Values::Shown,
                };
            } else if hidden {
                keep_secret(&mut secrets, arg);
                shown.push(HIDDEN.to_string());
                values = if is_flag {
                    Values::Shown
                } else {
                    Values::Hidden
                };
            } else {
                shown.push(quoted(arg));
                values = Values::Shown;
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
/// (`-hft`), `HF_TOKEN` and the like, and what argparse may read as one of the flags
/// (`--api-k`). An abbreviation that is ambiguous counts too: the server refuses it, but the
/// key is on the command line all the same.
fn names_a_secret(name: &str) -> bool {
    let is_long = name.starts_with("--");
    let name = name
        .trim_start_matches('-')
        .to_ascii_lowercase()
        .replace('_', "-");
    let abbreviated =
        is_long && !name.is_empty() && SECRET_FLAGS.iter().any(|flag| flag.starts_with(&name));
    abbreviated
        || name == "hft"
        || ["api-key", "token", "password", "secret"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// Keeps `value`, and each key of a list of them (`--api-key a,b`), the longest
/// first so a part never leaves the rest of a longer one behind.
fn keep_secret(secrets: &mut Vec<String>, value: &str) {
    secrets.extend(
        std::iter::once(value)
            .chain(value.split(|c: char| c == ',' || c.is_whitespace()))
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

        // Each with the keys on it, none of which may be shown or left in the output.
        let cases: &[(&[&str], &str)] = &[
            // vLLM's `--api-key` takes several keys.
            (
                &["--api-key", "key1", "key2", "--port", "80"],
                "--api-key *** *** --port 80",
            ),
            (&["--api-key=key1", "key2"], "--api-key=*** ***"),
            // argparse accepts abbreviations.
            (&["--api-k", "key1", "key2"], "--api-k *** ***"),
            (&["--api-k=key1"], "--api-k=***"),
            (&["--api_k=key1"], "--api_k=***"),
            (&["--api", "key1"], "--api ***"),
            (&["--hf-t", "key1"], "--hf-t ***"),
            (&["--hf-t=key1"], "--hf-t=***"),
            // A secret's flag without a value does not take the next one for it.
            (
                &["--hf-token", "--api-key", "key1"],
                "--hf-token --api-key ***",
            ),
            (
                &["--hf-token", "--api-key=key1"],
                "--hf-token --api-key=***",
            ),
            (&["--hf-token", "-hft", "key1"], "--hf-token -hft ***"),
            // llama.cpp takes a value that starts with a dash.
            (
                &["--api-key", "-key1", "--port", "80"],
                "--api-key *** --port 80",
            ),
            // The flag and its value in one argument.
            (&["--api-key key1 key2"], "--api-key ***"),
            // A key that looks like a variable is still the flag's value.
            (&["--api-key", "key1token="], "--api-key ***"),
        ];
        for (args, shown) in cases {
            let line = self::line(args);
            assert_eq!(line.shown, format!("llama-server {shown}"));
            let output = line.redact(&args.join(" "));
            assert!(
                !output.contains("key1") && !output.contains("key2"),
                "{output}"
            );
        }

        // Flags that only share their first letters with a secret's are shown with their values.
        let plain = "--host 127.0.0.1 --hf-repo a/b --api-server-count 2 -a name -- end";
        let args: Vec<&str> = plain.split(' ').collect();
        assert_eq!(self::line(&args).shown, format!("llama-server {plain}"));
        // So is a path with a space in it after such a word.
        assert_eq!(
            self::line(&["--model", "my-token files/m.gguf"]).shown,
            "llama-server --model \"my-token files/m.gguf\""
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
