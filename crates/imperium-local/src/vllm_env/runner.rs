//! Running a command without a shell, with its merged output cut into redacted lines.

use std::io::Read;
use std::process::Command;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

/// Longest a shown output line is.
pub(super) const MAX_LINE: usize = 400;
/// Masks what must not be shown or logged: credentials in URLs (`https://user:pass@host`) and
/// Hugging Face tokens (`hf_...`).
pub fn redact(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        // Userinfo ends at the first `@` before any `/`, space or `?`.
        let end = tail
            .find(|c: char| c == '/' || c == '?' || c.is_whitespace())
            .unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(userinfo_end) => {
                out.push_str("***@");
                rest = &tail[userinfo_end + 1..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    // Hugging Face tokens.
    let mut masked = String::with_capacity(out.len());
    let mut remaining = out.as_str();
    while let Some(at) = remaining.find("hf_") {
        let (head, tail) = remaining.split_at(at);
        masked.push_str(head);
        let token_len = tail
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .count();
        if token_len >= 3 + 16
            && head
                .chars()
                .last()
                .is_none_or(|c| !c.is_ascii_alphanumeric())
        {
            masked.push_str("hf_***");
        } else {
            masked.push_str(&tail[..token_len.max(3)]);
        }
        remaining = &tail[token_len.max(3)..];
    }
    masked.push_str(remaining);
    masked
}

/// How a command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunResult {
    Ok,
    /// The program is not installed.
    Missing,
    /// It could not start or exited unsuccessfully; why, in a few words.
    Failed(String),
}

/// Runs a command without a shell, handing its output to `on_line` as it comes.
pub trait Runner {
    fn run(&self, program: &str, args: &[String], on_line: &mut dyn FnMut(&str)) -> RunResult;
}

/// The real [`Runner`]. A command that runs longer than `timeout` is killed.
#[derive(Debug)]
pub struct SystemRunner {
    pub timeout: Duration,
}

impl Default for SystemRunner {
    fn default() -> Self {
        SystemRunner {
            // A first install downloads gigabytes; an hour is slow, not stuck.
            timeout: Duration::from_secs(60 * 60),
        }
    }
}

impl Runner for SystemRunner {
    fn run(&self, program: &str, args: &[String], on_line: &mut dyn FnMut(&str)) -> RunResult {
        run_piped(program, args, &|_| {}, self.timeout, on_line)
    }
}

/// Runs `program` without a shell with its output (both streams, merged) handed to `on_line`,
/// killing it after `timeout`. `configure` sets anything else on the command (an environment, a
/// working folder) before it starts; the standard streams are set here.
pub(crate) fn run_piped(
    program: &str,
    args: &[String],
    configure: &dyn Fn(&mut Command),
    timeout: Duration,
    on_line: &mut dyn FnMut(&str),
) -> RunResult {
    let Ok((mut reader, writer)) = std::io::pipe() else {
        return RunResult::Failed("could not read the command's output".into());
    };
    let Ok(errors) = writer.try_clone() else {
        return RunResult::Failed("could not read the command's output".into());
    };
    let mut command = Command::new(program);
    command.args(args);
    configure(&mut command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::from(errors));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let spawned = command.spawn();
    // The pipe's write ends live in `command`; the reader sees the end only when they close.
    drop(command);
    let child = match spawned {
        Ok(child) => Arc::new(Mutex::new(child)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return RunResult::Missing;
        }
        Err(error) => return RunResult::Failed(format!("could not start: {error}")),
    };
    // A watchdog kills the command at the deadline, which also ends the output.
    let done = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    {
        let (child, done, timed_out) = (child.clone(), done.clone(), timed_out.clone());
        let started = Instant::now();
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                if started.elapsed() >= timeout {
                    timed_out.store(true, Ordering::SeqCst);
                    let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }
    let mut pending = Vec::new();
    let mut buffer = [0u8; 8192];
    while let Ok(read) = reader.read(&mut buffer) {
        if read == 0 {
            break;
        }
        for &byte in &buffer[..read] {
            // Progress bars redraw with a carriage return; each redraw is a line.
            if byte == b'\n' || byte == b'\r' {
                emit(&mut pending, on_line);
            } else if pending.len() < MAX_LINE * 4 {
                pending.push(byte);
            }
        }
    }
    emit(&mut pending, on_line);
    let status = loop {
        let polled = child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_wait();
        match polled {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => {
                done.store(true, Ordering::SeqCst);
                return RunResult::Failed(error.to_string());
            }
        }
    };
    done.store(true, Ordering::SeqCst);
    if timed_out.load(Ordering::SeqCst) {
        return RunResult::Failed(format!("timed out after {timeout:?}"));
    }
    if status.success() {
        RunResult::Ok
    } else {
        RunResult::Failed(format!("exited with {status}"))
    }
}

pub(super) fn emit(pending: &mut Vec<u8>, on_line: &mut dyn FnMut(&str)) {
    // `wsl.exe` writes its own messages in UTF-16: read as bytes they are text with a NUL between
    // the characters.
    let text = String::from_utf8_lossy(pending).replace('\0', "");
    pending.clear();
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let mut line = redact(text);
    if line.chars().count() > MAX_LINE {
        line = line.chars().take(MAX_LINE).collect::<String>() + "...";
    }
    on_line(&line);
}
