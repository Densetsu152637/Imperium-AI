//! Remote runtimes: environments whose folders live in a running Docker container, a WSL
//! distribution, or a machine reached over SSH. The agent's file and command tools run there
//! through the runtime's own client (`docker exec`, `wsl.exe`, the system `ssh`), each call a
//! short-lived process; the approval layer above is unchanged.
//!
//! Commands are described as a [`ProcessSpec`] (built here, so it can be tested without any
//! of those programs) and run by a [`Runner`]: [`ProcessRunner`] in the daemon, a fake in tests.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::io::AsyncRead;
use tokio::process::Command;

use crate::ToolError;

/// Where a remote environment's tools run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remote {
    /// A running container, reached with `docker exec`.
    Docker { container: String },
    /// A WSL distribution, reached with `wsl.exe` (Windows only).
    Wsl { distro: String },
    /// A host reached with the system `ssh` client: a saved alias from the SSH config, or
    /// `user@host[:port]`. Keys and agents come from the user's SSH configuration.
    Ssh { host: String },
}

impl Remote {
    /// A short label for the interface, such as `runtime · ssh build-box`.
    pub fn label(&self) -> String {
        match self {
            Remote::Docker { container } => format!("runtime · docker container {container}"),
            Remote::Wsl { distro } => format!("runtime · WSL {distro}"),
            Remote::Ssh { host } => format!("runtime · ssh {host}"),
        }
    }

    /// The process that runs `script` with `sh -c` in `cwd` inside the runtime. Input piped to
    /// it reaches the script (Docker needs `-i` for that). The container and the SSH host
    /// follow a `--`, so a name that starts with `-` (a hand-edited environment file can hold
    /// one; saving refuses it) is a name, never an option such as `-oProxyCommand=...`.
    pub fn command(&self, cwd: &str, script: &str) -> ProcessSpec {
        match self {
            Remote::Docker { container } => ProcessSpec::new(
                "docker",
                ["exec", "-i", "-w", cwd, "--", container, "sh", "-c", script],
            ),
            // `--exec` runs `sh` directly: after a plain `--`, wsl.exe joins the arguments into
            // one line for the distribution's login shell, which would split the script.
            Remote::Wsl { distro } => ProcessSpec::new(
                "wsl.exe",
                ["-d", distro, "--cd", cwd, "--exec", "sh", "-c", script],
            ),
            Remote::Ssh { host } => {
                let (host, port) = ssh_target(host);
                let mut args: Vec<String> = ["-o", "BatchMode=yes", "-T"]
                    .iter()
                    .map(|arg| arg.to_string())
                    .collect();
                if let Some(port) = port {
                    args.extend(["-p".into(), port]);
                }
                // ssh hands the remote side one command line, run by the login shell.
                let inner = format!("cd {} && {script}", sh_quote(cwd));
                args.extend(["--".into(), host, format!("sh -c {}", sh_quote(&inner))]);
                ProcessSpec {
                    program: "ssh".into(),
                    args,
                }
            }
        }
    }

    /// The script that runs `command` in the background inside the runtime: it prints
    /// `<marker> <pid>` first (the harness takes that line as the command's remote process id
    /// and never shows it), then becomes `sh -c <command>`, and once that has ended the shell
    /// around it prints `<marker> end` (also taken), so a client that ends without that line is
    /// known to have left the command behind. With `setsid` the command leads a process group
    /// of its own (the id is the group's), so [`Remote::stop_script`] reaches everything it
    /// started; without it the id is the command's own process, and only that is signalled.
    /// The command is one quoted word at each level, so nothing in it is read by the shells
    /// around it. `marker` keeps only letters, digits and `-`.
    pub fn background_script(command: &str, marker: &str, setsid: bool) -> String {
        let marker = marker_word(marker);
        let inner = format!("echo \"{marker} $$\"; exec sh -c {}", sh_quote(command));
        // Started in the background, so it is not a group leader and `setsid` does not fork:
        // the shell that prints `$$` (and then becomes the command) is the group's leader.
        let leader = if setsid { "setsid " } else { "" };
        format!(
            "{leader}sh -c {} & wait $!; echo \"{marker} end\"",
            sh_quote(&inner)
        )
    }

    /// The script that runs `command` in the foreground inside the runtime: standard output and
    /// error and the exit code are the command's own. The command's process id is kept meanwhile
    /// in a file named for `marker` in the runtime's temporary folder, where
    /// [`Remote::stop_foreground_script`] finds it: ending the client here does not end the
    /// command there. With `setsid` the command leads a process group of its own. A runtime where
    /// the file cannot be made still runs the command. In braces, as `ssh` puts a `cd … &&` before
    /// it: nothing of it may run when that fails.
    pub fn foreground_script(command: &str, marker: &str) -> String {
        let marker = marker_word(marker);
        let inner = format!(
            "(umask 077; set -C; echo $$ > \"$1\") 2>/dev/null; exec sh -c {}",
            sh_quote(command)
        );
        format!(
            "{{ f=\"${{TMPDIR:-/tmp}}/{marker}\"; s=; \
             if command -v setsid >/dev/null 2>&1; then s=setsid; fi; \
             $s sh -c {} sh \"$f\" & wait $!; c=$?; rm -f \"$f\"; exit $c; }}",
            sh_quote(&inner)
        )
    }

    /// The script that stops the command [`Remote::foreground_script`] runs under `marker`, as
    /// [`Remote::stop_script`] stops one whose id is known: its process group when it leads one,
    /// else the process alone. A command that is only starting is waited for briefly. Without an
    /// id it stops nothing and exits before the [`STOP_SENTINEL`].
    pub fn stop_foreground_script(marker: &str) -> String {
        let marker = marker_word(marker);
        format!(
            "f=\"${{TMPDIR:-/tmp}}/{marker}\"; i=0; \
             while [ ! -s \"$f\" ] && [ \"$i\" -lt 2 ]; do sleep 1; i=$((i+1)); done; \
             p=$(cat \"$f\" 2>/dev/null); \
             case \"$p\" in ''|0|1|*[!0-9]*) exit 3;; esac; \
             if kill -0 \"-$p\" 2>/dev/null; then p=\"-$p\"; fi; \
             kill -TERM \"$p\" 2>/dev/null; i=0; \
             while [ \"$i\" -lt 3 ] && kill -0 \"$p\" 2>/dev/null; do sleep 1; i=$((i+1)); done; \
             if kill -0 \"$p\" 2>/dev/null; then kill -KILL \"$p\" 2>/dev/null; fi; \
             rm -f \"$f\"; echo {STOP_SENTINEL}"
        )
    }

    /// The script that stops `pid` in the runtime: the process group it leads when `group`
    /// (the command was started under `setsid`), else that process alone. TERM, up to three
    /// seconds for it to end, then KILL only if it is still there; last it prints
    /// [`STOP_SENTINEL`], which is how the caller knows the runtime ran the script (a client
    /// that fails, or exits without that word, did not reach it). `None` for a pid of 1 or
    /// less, which names no command of ours (`kill -1` would signal everything).
    ///
    /// A group is named as `-<pid>` straight after the signal, never after `--`: dash (the
    /// `/bin/sh` of Debian and Ubuntu) reads `--` as a process id, fails with "Illegal number",
    /// and signals nothing. After a signal option every shell's `kill` reads `-<pid>` as a
    /// process group.
    pub fn stop_script(pid: u32, group: bool) -> Option<String> {
        if pid <= 1 {
            return None;
        }
        let target = if group {
            format!("-{pid}")
        } else {
            pid.to_string()
        };
        Some(format!(
            "kill -TERM {target} 2>/dev/null; i=0; \
             while [ \"$i\" -lt 3 ] && kill -0 {target} 2>/dev/null; do sleep 1; i=$((i+1)); done; \
             if kill -0 {target} 2>/dev/null; then kill -KILL {target} 2>/dev/null; fi; \
             echo {STOP_SENTINEL}"
        ))
    }
}

/// `marker` with only what may stand unquoted in a script: letters, digits and `-`.
fn marker_word(marker: &str) -> String {
    marker
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect()
}

/// The word a stop script prints last: its presence in the call's output, not the client's exit
/// code, says the runtime was reached.
pub const STOP_SENTINEL: &str = "imperium-stop-done";

/// Whether a stop call's output shows the runtime ran the whole stop script.
pub fn stop_reached(stdout: &[u8]) -> bool {
    decode(stdout)
        .lines()
        .any(|line| line.trim() == STOP_SENTINEL)
}

/// A started process: what it writes, and the controls to wait for it and end it.
pub struct Spawned {
    pub stdout: Option<Box<dyn AsyncRead + Send + Unpin>>,
    pub stderr: Option<Box<dyn AsyncRead + Send + Unpin>>,
    pub child: Box<dyn SpawnedChild>,
}

/// How a started process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnEnd {
    /// It exited (`None`: a signal ended it).
    Exited(Option<i32>),
    /// A resource cap stopped it; the text says which.
    Limited(String),
    /// It was stopped.
    Stopped,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The controls of a [`Spawned`] process.
pub trait SpawnedChild: Send {
    /// Waits for the process to end.
    fn wait(&mut self) -> BoxFuture<'_, SpawnEnd>;

    /// Ends the process and waits for it.
    fn kill(&mut self) -> BoxFuture<'_, ()>;

    /// Waits until nothing the process started is left (a cap unit keeps them until then).
    fn finished(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    /// The process id on this machine, when it has one.
    fn id(&self) -> Option<u32> {
        None
    }

    /// The cap unit it runs in, when it runs in one.
    fn unit(&self) -> Option<imperium_limits::UnitHandle> {
        None
    }
}

/// A program and its arguments, not yet started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSpec {
    pub program: String,
    pub args: Vec<String>,
}

impl ProcessSpec {
    pub fn new<S: AsRef<str>>(program: &str, args: impl IntoIterator<Item = S>) -> Self {
        ProcessSpec {
            program: program.into(),
            args: args
                .into_iter()
                .map(|arg| arg.as_ref().to_string())
                .collect(),
        }
    }
}

impl fmt::Display for ProcessSpec {
    /// The command line, for messages and tests (not for a shell: nothing is quoted).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.program)?;
        for arg in &self.args {
            write!(f, " {arg}")?;
        }
        Ok(())
    }
}

/// What a finished process left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunOutput {
    /// The exit code; `None` when a signal ended it.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl RunOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// Standard error (or output, when that is empty) as one trimmed line of text.
    pub fn message(&self) -> String {
        let stderr = decode(&self.stderr);
        let text = if stderr.trim().is_empty() {
            decode(&self.stdout)
        } else {
            stderr
        };
        text.trim().to_string()
    }
}

/// Text a program wrote: UTF-8, or UTF-16LE as `wsl.exe` writes its own messages.
pub fn decode(bytes: &[u8]) -> String {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !pairs.is_empty() && rest.is_empty() && pairs.iter().all(|pair| pair[1] == 0) {
        let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        return String::from_utf16_lossy(&units)
            .trim_start_matches('\u{feff}')
            .to_string();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

pub type RunFuture<'a> = Pin<Box<dyn Future<Output = Result<RunOutput, ToolError>> + Send + 'a>>;

/// Runs processes for remote runtimes.
pub trait Runner: Send + Sync + fmt::Debug {
    /// Runs `spec` to completion, writing `stdin` to it when given, and gives up after
    /// `timeout`. Failing to start the program is an error; a non-zero exit is not.
    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        stdin: Option<&'a [u8]>,
        timeout: Duration,
    ) -> RunFuture<'a>;

    /// Starts `spec` and returns it running, its output still to be read: the client of a
    /// background command, which lives as long as the command does.
    ///
    /// # Errors
    /// When the program cannot start, or this runner starts nothing that outlives a call (the
    /// default).
    fn spawn(&self, _spec: &ProcessSpec) -> Result<Spawned, ToolError> {
        Err(ToolError::Invalid(
            "this runner cannot start a background command".into(),
        ))
    }

    /// Runs `spec` to its end without async support and gives up after `timeout`: the short
    /// call that stops a background command's remote process group, made where nothing can be
    /// awaited. Only standard output is kept, and it is waited for no longer than `timeout`.
    ///
    /// # Errors
    /// When the program cannot start, times out, or this runner cannot make such a call (the
    /// default).
    fn run_blocking(
        &self,
        _spec: &ProcessSpec,
        _timeout: Duration,
    ) -> Result<RunOutput, ToolError> {
        Err(ToolError::Invalid(
            "this runner cannot make a blocking call".into(),
        ))
    }
}

/// Most bytes of standard output a [`Runner::run_blocking`] call keeps.
const BLOCKING_OUTPUT: u64 = 64 * 1024;

/// Starts real processes.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessRunner;

/// The command that starts a remote runtime's client (`docker exec`, `wsl.exe`, `ssh`): it
/// inherits nothing beyond stdio.
fn client_command(spec: &ProcessSpec) -> Command {
    let mut command = Command::new(&spec.program);
    imperium_ipc::close_inherited_on_exec(command.as_std_mut());
    command.args(&spec.args);
    command
}

/// What a client's resource unit is called. The program is one word here; quoted when it holds
/// a space, so a reader of the label never takes part of a folder name for the program.
fn client_label(spec: &ProcessSpec) -> String {
    let program = if spec.program.contains(char::is_whitespace) {
        format!("\"{}\"", spec.program)
    } else {
        spec.program.clone()
    };
    format!("{program} {}", spec.args.join(" "))
}

/// A background command's client, started by `caps::Capped::spawn`.
struct CappedChild(crate::caps::Capped);

impl SpawnedChild for CappedChild {
    fn wait(&mut self) -> BoxFuture<'_, SpawnEnd> {
        Box::pin(async move {
            match self.0.wait().await {
                crate::caps::Outcome::Exited(code) => SpawnEnd::Exited(code),
                crate::caps::Outcome::Limited(text) => SpawnEnd::Limited(text),
                crate::caps::Outcome::Stopped => SpawnEnd::Stopped,
            }
        })
    }

    fn kill(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.0.kill().await })
    }

    fn finished(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.0.finished().await })
    }

    fn id(&self) -> Option<u32> {
        self.0.id()
    }

    fn unit(&self) -> Option<imperium_limits::UnitHandle> {
        self.0.handle()
    }
}

impl Runner for ProcessRunner {
    fn spawn(&self, spec: &ProcessSpec) -> Result<Spawned, ToolError> {
        let command = client_command(spec);
        // Counted against the session and environment of the workspace that asked
        // ([`crate::caps::with_scope_sync`]), as a call is.
        let scope = crate::caps::current_scope();
        let label = client_label(spec);
        let run = crate::caps::RunSpec::new(crate::caps::CapClass::Command, &label, &scope, None);
        let mut capped =
            crate::caps::Capped::spawn(command, run, false, None).map_err(|error| match error {
                ToolError::Io(message) => ToolError::Io(format!("{}: {message}", spec.program)),
                other => other,
            })?;
        // Only a background command's client starts here (`run_blocking` is the call's).
        if let Some(handle) = capped.handle() {
            handle.mark_background();
        }
        let stdout = capped
            .stdout
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn AsyncRead + Send + Unpin>);
        let stderr = capped
            .stderr
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn AsyncRead + Send + Unpin>);
        Ok(Spawned {
            stdout,
            stderr,
            child: Box::new(CappedChild(capped)),
        })
    }

    fn run_blocking(&self, spec: &ProcessSpec, timeout: Duration) -> Result<RunOutput, ToolError> {
        use std::io::Read;
        let failed = |error: std::io::Error| ToolError::Io(format!("{}: {error}", spec.program));
        let mut command = client_command(spec);
        let plain = command.as_std_mut();
        // Standard error is not read (a client's banners and warnings say nothing the caller
        // uses), so it cannot fill a pipe and hold the call up.
        plain
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        // A stop call acts only on a command that already started, so it is not under a cap
        // (as `caps::quietly` is not).
        let mut child = plain.spawn().map_err(failed)?;
        let deadline = std::time::Instant::now() + timeout;
        // Standard output is read on a thread of its own while the call runs, and waited for
        // only until the deadline: a process the client left behind can hold the pipe open.
        let (sender, read) = std::sync::mpsc::channel();
        if let Some(pipe) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut stdout = Vec::new();
                let _ = pipe.take(BLOCKING_OUTPUT).read_to_end(&mut stdout);
                let _ = sender.send(stdout);
            });
        }
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if std::time::Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ToolError::Timeout(timeout.as_secs()));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(error) => return Err(failed(error)),
            }
        };
        let left = deadline
            .saturating_duration_since(std::time::Instant::now())
            .max(Duration::from_millis(500));
        let stdout = read.recv_timeout(left).unwrap_or_default();
        Ok(RunOutput {
            code: status.code(),
            stdout,
            stderr: Vec::new(),
        })
    }

    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        stdin: Option<&'a [u8]>,
        timeout: Duration,
    ) -> RunFuture<'a> {
        Box::pin(async move {
            let command = client_command(spec);
            // A command cap applies to the client process, counted against the session and
            // environment of the workspace that asked ([`crate::caps::with_scope`]); the
            // runtime's own limits are its own (the container's, the remote host's).
            let scope = crate::caps::current_scope();
            let label = client_label(spec);
            let run =
                crate::caps::RunSpec::new(crate::caps::CapClass::Command, &label, &scope, None);
            let output = crate::caps::run_capped(command, run, stdin, timeout)
                .await
                .map_err(|error| match error {
                    ToolError::Io(message) => ToolError::Io(format!("{}: {message}", spec.program)),
                    other => other,
                })?;
            // A client that left processes behind (it should not) does not keep them.
            if let Some(left) = &output.lingering {
                left.stop();
            }
            if let Some(limited) = output.limited {
                return Err(ToolError::Io(format!(
                    "{}: stopped: {limited}",
                    spec.program
                )));
            }
            Ok(RunOutput {
                code: output.code,
                stdout: output.stdout,
                stderr: output.stderr,
            })
        })
    }
}

/// Quotes `text` as one word for a POSIX shell.
pub fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Splits `user@host:port` into the destination and port; an alias or `user@host` has no port.
pub fn ssh_target(host: &str) -> (String, Option<String>) {
    match host.rsplit_once(':') {
        Some((destination, port))
            if !destination.contains(':')
                && !port.is_empty()
                && port.chars().all(|c| c.is_ascii_digit()) =>
        {
            (destination.to_string(), Some(port.to_string()))
        }
        _ => (host.to_string(), None),
    }
}

/// A path as WSL sees it: `C:\work\x` becomes `/mnt/c/work/x`, and a `\\wsl$\<distro>\…` or
/// `\\wsl.localhost\<distro>\…` path becomes the path inside the distribution. Linux paths are
/// returned unchanged.
pub fn wsl_path(path: &str) -> String {
    let path = path.trim();
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = path[2..].replace('\\', "/");
        let rest = rest.trim_start_matches('/');
        return if rest.is_empty() {
            format!("/mnt/{drive}")
        } else {
            format!("/mnt/{drive}/{}", rest.trim_end_matches('/'))
        };
    }
    let unix = path.replace('\\', "/");
    for prefix in ["//wsl$/", "//wsl.localhost/"] {
        if let Some(rest) = unix
            .get(..prefix.len())
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .map(|_| &unix[prefix.len()..])
        {
            // Drop the distribution's name.
            let inside = rest.split_once('/').map_or("", |(_, inside)| inside);
            return format!("/{}", inside.trim_end_matches('/'));
        }
    }
    path.to_string()
}

/// `path` with `.` and `..` resolved and `/` separators, if it is absolute and does not climb
/// above `/`.
pub fn normalize_posix(path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_label_quotes_a_program_path_with_a_space() {
        let spaced = ProcessSpec::new(r"C:\Users\Jane Doe\bin\ssh.exe", ["-V"]);
        assert_eq!(
            client_label(&spaced),
            r#""C:\Users\Jane Doe\bin\ssh.exe" -V"#
        );
        assert_eq!(
            client_label(&ProcessSpec::new("docker", ["ps"])),
            "docker ps"
        );
    }

    #[test]
    fn docker_runs_in_the_container_at_the_folder() {
        let spec = Remote::Docker {
            container: "web".into(),
        }
        .command("/srv/app", "ls -1");
        assert_eq!(
            spec.to_string(),
            "docker exec -i -w /srv/app -- web sh -c ls -1"
        );
        assert_eq!(
            spec.args.last().unwrap(),
            "ls -1",
            "the script is one argument"
        );
    }

    #[test]
    fn wsl_runs_sh_in_the_distribution_at_the_folder() {
        let spec = Remote::Wsl {
            distro: "Ubuntu".into(),
        }
        .command(&wsl_path(r"C:\Users\me\project"), "cargo test");
        assert_eq!(
            spec.to_string(),
            "wsl.exe -d Ubuntu --cd /mnt/c/Users/me/project --exec sh -c cargo test"
        );
    }

    #[test]
    fn ssh_quotes_the_folder_and_script_for_the_remote_shell() {
        let spec = Remote::Ssh {
            host: "me@build:2222".into(),
        }
        .command("/home/me/it's here", "echo 'hi'");
        assert_eq!(
            spec.args,
            [
                "-o",
                "BatchMode=yes",
                "-T",
                "-p",
                "2222",
                "--",
                "me@build",
                r#"sh -c 'cd '\''/home/me/it'\''\'\'''\''s here'\'' && echo '\''hi'\'''"#,
            ]
        );
        let alias = Remote::Ssh {
            host: "devbox".into(),
        }
        .command("/w", "true");
        assert_eq!(alias.args[3..5], ["--", "devbox"], "{alias}");
    }

    #[test]
    fn a_name_that_looks_like_an_option_stays_a_name() {
        let ssh = Remote::Ssh {
            host: "-oProxyCommand=x".into(),
        }
        .command("/w", "true");
        let at = ssh.args.iter().position(|arg| arg == "--").unwrap();
        assert_eq!(ssh.args[at + 1], "-oProxyCommand=x", "{ssh}");
        assert_eq!(ssh.args.len(), at + 3, "only the script follows: {ssh}");
        let docker = Remote::Docker {
            container: "--privileged".into(),
        }
        .command("/w", "true");
        let at = docker.args.iter().position(|arg| arg == "--").unwrap();
        assert_eq!(docker.args[at + 1], "--privileged", "{docker}");
        assert_eq!(docker.args[at + 2], "sh", "{docker}");
        assert!(
            !docker.args[..at].iter().any(|arg| arg == "--privileged"),
            "{docker}"
        );
    }

    #[test]
    fn ssh_targets_split_off_a_port() {
        assert_eq!(ssh_target("devbox"), ("devbox".into(), None));
        assert_eq!(ssh_target("me@host"), ("me@host".into(), None));
        assert_eq!(
            ssh_target("me@host:22"),
            ("me@host".into(), Some("22".into()))
        );
        assert_eq!(ssh_target("host:x"), ("host:x".into(), None));
    }

    #[test]
    fn windows_paths_are_translated_for_wsl() {
        assert_eq!(wsl_path(r"C:\Users\me\x\"), "/mnt/c/Users/me/x");
        assert_eq!(wsl_path("d:/data"), "/mnt/d/data");
        assert_eq!(wsl_path(r"E:\"), "/mnt/e");
        assert_eq!(wsl_path(r"\\wsl$\Ubuntu\home\me"), "/home/me");
        assert_eq!(wsl_path(r"\\wsl.localhost\Debian\srv\"), "/srv");
        assert_eq!(wsl_path("/home/me"), "/home/me");
    }

    #[test]
    fn posix_paths_normalise_without_escaping_the_root() {
        assert_eq!(normalize_posix("/a/./b/../c/").as_deref(), Some("/a/c"));
        assert_eq!(normalize_posix("/").as_deref(), Some("/"));
        assert_eq!(normalize_posix("/.."), None);
        assert_eq!(normalize_posix("relative"), None);
    }

    #[test]
    fn a_background_script_prints_its_marker_and_quotes_the_command_at_each_level() {
        let command = "x'; touch /tmp/pwn; echo '$(id)`id`";
        let inner = format!(
            "echo \"imperium-pid-1 $$\"; exec sh -c {}",
            sh_quote(command)
        );
        let plain = Remote::background_script(command, "imperium-pid-1", false);
        assert_eq!(
            plain,
            format!(
                "sh -c {} & wait $!; echo \"imperium-pid-1 end\"",
                sh_quote(&inner)
            )
        );
        let leader = Remote::background_script(command, "imperium-pid-1", true);
        assert_eq!(
            leader,
            format!(
                "setsid sh -c {} & wait $!; echo \"imperium-pid-1 end\"",
                sh_quote(&inner)
            )
        );
        // Whatever the marker holds, only letters, digits and `-` get into the script.
        let odd = Remote::background_script("true", "a b';c\"$(x)", false);
        assert_eq!(
            odd,
            format!(
                "sh -c {} & wait $!; echo \"abcx end\"",
                sh_quote("echo \"abcx $$\"; exec sh -c 'true'")
            )
        );
        // Through the runtime's client the script stays one argument or one quoted word.
        let spec = Remote::Docker {
            container: "web".into(),
        }
        .command("/app", &plain);
        assert_eq!(spec.args.last().unwrap(), &plain);
        let ssh = Remote::Ssh {
            host: "devbox".into(),
        }
        .command("/app", &plain);
        // The client's own `sh -c`, then the script's two: the command added none.
        assert_eq!(
            ssh.args.last().unwrap().matches("sh -c").count(),
            3,
            "{ssh}"
        );
    }

    #[test]
    fn a_foreground_script_quotes_the_command_and_its_stop_reads_the_same_file() {
        let command = "x'; touch /tmp/pwn; echo '$(id)`id`";
        let script = Remote::foreground_script(command, "imperium-pid-1");
        let inner = format!(
            "(umask 077; set -C; echo $$ > \"$1\") 2>/dev/null; exec sh -c {}",
            sh_quote(command)
        );
        assert!(
            script.contains(&format!(
                "$s sh -c {} sh \"$f\" & wait $!",
                sh_quote(&inner)
            )),
            "{script}"
        );
        // Whatever the marker holds, only letters, digits and `-` get into either script.
        let file = "f=\"${TMPDIR:-/tmp}/abcx\";";
        for script in [
            Remote::foreground_script("true", "a b';c\"$(x)"),
            Remote::stop_foreground_script("a b';c\"$(x)"),
        ] {
            assert!(script.contains(file), "{script}");
        }
        let stop = Remote::stop_foreground_script("imperium-pid-1");
        assert!(
            stop.ends_with(&format!("echo {STOP_SENTINEL}")) && stop.contains("exit 3;; esac;"),
            "{stop}"
        );
    }

    #[test]
    fn a_stop_script_signals_the_group_or_the_process_and_ends_with_its_sentinel() {
        let group = Remote::stop_script(4242, true).unwrap();
        assert!(
            group.starts_with("kill -TERM -4242 2>/dev/null;"),
            "{group}"
        );
        assert!(
            group.contains("if kill -0 -4242 2>/dev/null; then kill -KILL -4242 2>/dev/null; fi"),
            "KILL only while the group is still there: {group}"
        );
        assert!(group.ends_with(&format!("echo {STOP_SENTINEL}")), "{group}");
        // A group stop never falls back to the lone process, and the reverse.
        assert!(!group.contains("kill -TERM 4242"), "{group}");
        let lone = Remote::stop_script(4242, false).unwrap();
        assert!(lone.starts_with("kill -TERM 4242 2>/dev/null;"), "{lone}");
        assert!(!lone.contains("-4242"), "{lone}");
        assert!(
            lone.contains("then kill -KILL 4242 2>/dev/null; fi"),
            "{lone}"
        );
        let term = lone.find("-TERM").unwrap();
        let kill = lone.find("-KILL").unwrap();
        assert!(term < kill, "{lone}");
        // 1 and 0 name no command of ours (`kill -1` would reach every process).
        assert_eq!(Remote::stop_script(1, true), None);
        assert_eq!(Remote::stop_script(0, false), None);
    }

    /// The group stop run by this machine's `sh` (dash on Debian and Ubuntu, whose `kill` takes
    /// no `--`) ends every process of the group, the leader and what it started.
    #[cfg(unix)]
    #[test]
    fn a_group_stop_run_by_the_system_sh_ends_the_whole_group() {
        use std::os::unix::process::CommandExt;
        let alive = |pid: u32| {
            std::process::Command::new("sh")
                .args(["-c", &format!("kill -0 -{pid} 2>/dev/null")])
                .status()
                .is_ok_and(|status| status.success())
        };
        let mut leader = std::process::Command::new("sh")
            .args(["-c", "sleep 30.4127 & sleep 30.4128; wait"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = leader.id();
        std::thread::sleep(Duration::from_millis(200));
        assert!(alive(pid), "the group runs");
        // Reaped as soon as it ends, so a zombie leader does not keep the group alive.
        let reaped = std::thread::spawn(move || leader.wait());
        let script = Remote::stop_script(pid, true).unwrap();
        let output = std::process::Command::new("sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        assert!(stop_reached(&output.stdout), "{output:?}");
        let mut gone = false;
        for _ in 0..50 {
            if !alive(pid) {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if !gone {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &format!("-{pid}")])
                .status();
        }
        let _ = reaped.join();
        assert!(gone, "the group outlived its stop: {output:?}");
    }

    #[test]
    fn only_the_sentinel_says_a_stop_call_reached_the_runtime() {
        assert!(stop_reached(format!("{STOP_SENTINEL}\n").as_bytes()));
        assert!(stop_reached(
            format!("motd\r\n{STOP_SENTINEL}\r\n").as_bytes()
        ));
        assert!(!stop_reached(b""));
        assert!(!stop_reached(
            b"ssh: connect to host devbox: No route to host\n"
        ));
    }

    #[test]
    fn utf16_output_from_wsl_is_decoded() {
        let bytes: Vec<u8> = "Ubuntu\r\n"
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        assert_eq!(decode(&bytes), "Ubuntu\r\n");
        assert_eq!(decode(b"plain"), "plain");
    }
}
