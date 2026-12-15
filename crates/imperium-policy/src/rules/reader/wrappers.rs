//! Wrappers (`env`, `sudo`, `time`...) and launchers (`sh -c`, `xargs`, `find -exec`) a command
//! is read through.

use super::{CommandPart, Form, dynamic_program, program_name, unquote};
use crate::rules::bash::SAFE_ASSIGNMENTS;

// ---------------------------------------------------------------------------------------
// Wrappers and launchers
// ---------------------------------------------------------------------------------------

/// What a leading wrapper takes off the front of a command.
struct Step {
    consumed: usize,
    /// A launcher (`sudo`, `env`, `exec`): stripped for deny and ask rules, never for allow.
    launcher: bool,
    /// A file the wrapper writes.
    output: Option<String>,
    /// A shell script the wrapper runs (`env -S 'cmd args'`).
    script: Option<String>,
}

impl Step {
    fn of(consumed: usize, words: &[String]) -> Option<Self> {
        (consumed > 0 && consumed < words.len()).then_some(Self {
            consumed,
            launcher: false,
            output: None,
            script: None,
        })
    }

    fn launcher(consumed: usize, words: &[String]) -> Option<Self> {
        Self::of(consumed, words).map(|step| Self {
            launcher: true,
            ..step
        })
    }
}

/// Index of the first word after the options that start at `words[1]`. A flag in
/// `value_flags` takes the next word too.
fn options_end(words: &[String], value_flags: &[&str]) -> usize {
    let mut at = 1;
    while let Some(word) = words.get(at) {
        if word == "--" {
            at += 1;
            break;
        }
        if !word.starts_with('-') || word == "-" {
            break;
        }
        at += if value_flags.contains(&word.as_str()) {
            2
        } else {
            1
        };
    }
    at.min(words.len())
}

/// The wrapper or launcher `words` starts with, if it runs something after itself.
fn wrapper_step(words: &[String]) -> Option<Step> {
    let name = program_name(words.first()?);
    // A wrapper written with a path, quotes, another case or `.exe` is still a wrapper for
    // deny and ask rules, but an allow rule must not look past it: `./nohup` is not `nohup`.
    let bare = words.first().is_some_and(|word| *word == name);
    let step = match name.as_str() {
        "timeout" => Step::of(
            options_end(words, &["-k", "-s", "--kill-after", "--signal"]) + 1,
            words,
        ),
        "time" => {
            let mut at = 1;
            let mut output = None;
            while let Some(word) = words.get(at) {
                if word == "-o" || word == "--output" {
                    output = words.get(at + 1).map(|file| unquote(file));
                    at += 2;
                } else if let Some(file) = word.strip_prefix("--output=") {
                    output = Some(unquote(file));
                    at += 1;
                } else if word == "-f" || word == "--format" {
                    at += 2;
                } else if word.starts_with('-') && word != "-" {
                    at += 1;
                } else {
                    break;
                }
            }
            Step::of(at, words).map(|step| Step { output, ..step })
        }
        "nice" => Step::of(options_end(words, &["-n", "--adjustment"]), words),
        "stdbuf" => Step::of(
            options_end(words, &["-i", "-o", "-e", "--input", "--output", "--error"]),
            words,
        ),
        "command" => {
            let looks_up = words
                .get(1)
                .is_some_and(|w| w.starts_with('-') && w.contains(['v', 'V']));
            if looks_up {
                None
            } else {
                Step::of(options_end(words, &[]), words)
            }
        }
        "nohup" | "builtin" | "noglob" => Step::of(1, words),
        "xargs" => words
            .get(1)
            .filter(|w| !w.starts_with('-'))
            .and_then(|_| Step::of(1, words)),
        "env" => {
            let mut at = 1;
            while let Some(word) = words.get(at) {
                if word == "-S" || word == "--split-string" {
                    let script = words.get(at + 1).map(|text| unquote(text))?;
                    return Some(Step {
                        consumed: words.len(),
                        launcher: true,
                        output: None,
                        script: Some(script),
                    });
                }
                if let Some(script) = word.strip_prefix("--split-string=") {
                    return Some(Step {
                        consumed: words.len(),
                        launcher: true,
                        output: None,
                        script: Some(unquote(script)),
                    });
                }
                if word == "--" {
                    at += 1;
                    break;
                }
                if !word.starts_with('-') || word == "-" {
                    break;
                }
                at += if matches!(word.as_str(), "-u" | "--unset" | "-C" | "--chdir") {
                    2
                } else {
                    1
                };
            }
            Step::launcher(at, words)
        }
        "sudo" => Step::launcher(
            options_end(
                words,
                &[
                    "-u",
                    "-g",
                    "-C",
                    "-h",
                    "-p",
                    "-r",
                    "-t",
                    "-T",
                    "-U",
                    "-D",
                    "-R",
                    "--user",
                    "--group",
                    "--host",
                    "--prompt",
                    "--role",
                    "--type",
                    "--other-user",
                    "--chdir",
                    "--chroot",
                ],
            ),
            words,
        ),
        "doas" => Step::launcher(options_end(words, &["-u", "-C"]), words),
        "exec" => Step::launcher(options_end(words, &["-a"]), words),
        "coproc" => Step::launcher(1, words),
        _ => None,
    };
    step.map(|step| Step {
        launcher: step.launcher || !bare,
        ..step
    })
}

/// `NAME` of a leading `NAME=value` or `NAME+=value` word.
fn assignment_name(word: &str) -> Option<&str> {
    let (name, _) = word.split_once('=')?;
    let name = name.strip_suffix('+').unwrap_or(name);
    let mut chars = name.chars();
    let first = chars.next()?;
    ((first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then_some(name)
}

/// What a command launches that the rules must also see: shell scripts to read, and commands
/// (`xargs`, `find -exec`, `parallel`) to treat as parts of their own.
pub(super) fn launched(core: &[String]) -> (Vec<String>, Vec<Vec<String>>) {
    let mut scripts = Vec::new();
    let mut commands = Vec::new();
    let Some(first) = core.first() else {
        return (scripts, commands);
    };
    match program_name(first).as_str() {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" | "mksh" | "fish" => {
            let mut at = 1;
            while let Some(word) = core.get(at) {
                let letters = word.strip_prefix('-').filter(|rest| !rest.starts_with('-'));
                if word == "--" || letters.is_none() {
                    break;
                }
                if letters.is_some_and(|letters| letters.contains('c')) {
                    if let Some(script) = core.get(at + 1) {
                        scripts.push(unquote(script));
                    }
                    break;
                }
                at += if matches!(word.as_str(), "-o" | "-O") {
                    2
                } else {
                    1
                };
            }
        }
        "eval" => {
            let joined = core[1..]
                .iter()
                .map(|word| unquote(word))
                .collect::<Vec<_>>()
                .join(" ");
            if !joined.trim().is_empty() {
                scripts.push(joined);
            }
        }
        "xargs" => {
            let at = options_end(
                core,
                &[
                    "-n",
                    "-P",
                    "-I",
                    "-L",
                    "-s",
                    "-d",
                    "-E",
                    "-a",
                    "--max-args",
                    "--max-procs",
                    "--replace",
                    "--max-lines",
                    "--delimiter",
                    "--eof",
                    "--arg-file",
                ],
            );
            if at < core.len() {
                commands.push(core[at..].to_vec());
            }
        }
        "parallel" => {
            let at = options_end(
                core,
                &[
                    "-j",
                    "-n",
                    "-N",
                    "-S",
                    "-a",
                    "--jobs",
                    "--max-args",
                    "--arg-file",
                    "--sshlogin",
                ],
            );
            let end = core[at..]
                .iter()
                .position(|word| word.starts_with(":::"))
                .map_or(core.len(), |at_marker| at + at_marker);
            if at < end {
                commands.push(core[at..end].to_vec());
            }
        }
        "find" => {
            let mut at = 1;
            while at < core.len() {
                if matches!(core[at].as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") {
                    let start = at + 1;
                    let end = core[start..]
                        .iter()
                        .position(|word| matches!(unquote(word).as_str(), ";" | "+"))
                        .map_or(core.len(), |found| start + found);
                    if start < end {
                        commands.push(core[start..end].to_vec());
                    }
                    at = end;
                }
                at += 1;
            }
        }
        _ => {}
    }
    (scripts, commands)
}

impl CommandPart {
    /// A part of a line read as POSIX words: wrappers, launchers and assignments stripped.
    pub(super) fn new(words: &[String]) -> Self {
        let mut forms = vec![Form {
            text: words.join(" "),
            allow: true,
        }];
        let mut offsets = vec![0usize];
        let mut assigned = Vec::new();
        let mut outputs = Vec::new();
        let mut offset = 0;
        let mut allow = true;
        loop {
            let rest = &words[offset..];
            let consumed = if let Some(name) = rest.first().and_then(|w| assignment_name(w)) {
                if !SAFE_ASSIGNMENTS.contains(&name) {
                    allow = false;
                }
                assigned.push(name.to_string());
                1
            } else if let Some(step) = wrapper_step(rest) {
                allow &= !step.launcher;
                outputs.extend(step.output);
                if step.script.is_some() {
                    break;
                }
                step.consumed
            } else {
                break;
            };
            if consumed == 0 || consumed >= rest.len() {
                break;
            }
            offset += consumed;
            offsets.push(offset);
            forms.push(Form {
                text: words[offset..].join(" "),
                allow,
            });
        }
        let core = words[offset..].to_vec();
        let dynamic = offsets.iter().any(|start| {
            words[*start..]
                .first()
                .is_some_and(|word| assignment_name(word).is_none() && dynamic_program(word))
        });
        let named_forms = offsets
            .iter()
            .filter_map(|start| {
                let rest = &words[*start..];
                let first = rest.first()?;
                let name = program_name(first);
                let named = std::iter::once(name.as_str())
                    .chain(rest[1..].iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ");
                (named != rest.join(" ")).then_some(named)
            })
            .collect();
        Self {
            text: words.join(" "),
            assigned,
            core,
            dynamic,
            embedded: false,
            forms,
            named_forms,
            outputs,
        }
    }
}

/// The scripts of `env -S` launchers anywhere in a part's wrapper chain.
pub(super) fn env_scripts(words: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    let mut offset = 0;
    loop {
        let rest = &words[offset..];
        let consumed = if assignment_name(rest.first().map_or("", String::as_str)).is_some() {
            1
        } else if let Some(step) = wrapper_step(rest) {
            if let Some(script) = step.script {
                found.push(script);
                break;
            }
            step.consumed
        } else {
            break;
        };
        if consumed == 0 || consumed >= rest.len() {
            break;
        }
        offset += consumed;
    }
    found
}
