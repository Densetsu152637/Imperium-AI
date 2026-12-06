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
    /// and never shows it), then becomes `sh -c <command>`. With `setsid` the command leads a
    /// process group of its own (the id is the group's), so [`Remote::stop_script`] reaches
    /// everything it started; without it the id is the shell's only. The command is one quoted
    /// word at each level, so nothing in it is read by the shells around it. `marker` keeps
    /// only letters, digits and `-`.
    pub fn background_script(command: &str, marker: &str, setsid: bool) -> String {
        let marker: String = marker
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        let inner = format!("echo \"{marker} $$\"; exec sh -c {}", sh_quote(command));
        if setsid {
            // Started in the background, so it is not a group leader and `setsid` does not fork:
            // the shell that prints `$$` is the group's leader.
            format!("setsid sh -c {} & wait $!", sh_quote(&inner))
        } else {
            inner
        }
    }

    /// The script that stops the process group `pid` leads in the runtime (`pid` alone when it
    /// leads none): TERM, up to three seconds for it to end, then KILL for whatever is left.
    pub fn stop_script(pid: u32) -> String {
        format!(
            "kill -TERM -- -{pid} 2>/dev/null || kill -TERM {pid} 2>/dev/null; i=0; \
             while [ \"$i\" -lt 3 ] && {{ kill -0 -- -{pid} 2>/dev/null || kill -0 {pid} 2>/dev/null; }}; \
             do sleep 1; i=$((i+1)); done; \
             kill -KILL -- -{pid} 2>/dev/null || kill -KILL {pid} 2>/dev/null"
        )
    }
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
    /// awaited (a table dropped with its session).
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
        let label = format!("{} {}", spec.program, spec.args.join(" "));
        let run = crate::caps::RunSpec::new(crate::caps::CapClass::Command, &label, &scope, None);
        let mut capped =
            crate::caps::Capped::spawn(command, run, false, None).map_err(|error| match error {
                ToolError::Io(message) => ToolError::Io(format!("{}: {message}", spec.program)),
                other => other,
            })?;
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
        plain
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        // A stop call acts only on a command that already started, so it is not under a cap
        // (as `caps::quietly` is not).
        let mut child = plain.spawn().map_err(failed)?;
        let deadline = std::time::Instant::now() + timeout;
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
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        if let Some(mut pipe) = child.stdout.take() {
            let _ = pipe.read_to_end(&mut stdout);
        }
        if let Some(mut pipe) = child.stderr.take() {
            let _ = pipe.read_to_end(&mut stderr);
        }
        Ok(RunOutput {
            code: status.code(),
            stdout,
            stderr,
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
            let label = format!("{} {}", spec.program, spec.args.join(" "));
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
        let plain = Remote::background_script(command, "imperium-pid-1", false);
        assert_eq!(
            plain,
            format!(
                "echo \"imperium-pid-1 $$\"; exec sh -c {}",
                sh_quote(command)
            )
        );
        let leader = Remote::background_script(command, "imperium-pid-1", true);
        let inner = format!(
            "echo \"imperium-pid-1 $$\"; exec sh -c {}",
            sh_quote(command)
        );
        assert_eq!(
            leader,
            format!("setsid sh -c {} & wait $!", sh_quote(&inner))
        );
        // Whatever the marker holds, only letters, digits and `-` get into the script.
        let odd = Remote::background_script("true", "a b';c\"$(x)", false);
        assert_eq!(odd, "echo \"abcx $$\"; exec sh -c 'true'");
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
        assert_eq!(
            ssh.args.last().unwrap().matches("sh -c").count(),
            2,
            "{ssh}"
        );
    }

    #[test]
    fn a_stop_script_signals_the_group_then_the_process_and_ends_with_kill() {
        let script = Remote::stop_script(4242);
        assert!(script.starts_with("kill -TERM -- -4242 2>/dev/null || kill -TERM 4242"));
        assert!(script.ends_with("kill -KILL -- -4242 2>/dev/null || kill -KILL 4242 2>/dev/null"));
        let term = script.find("-TERM").unwrap();
        let kill = script.find("-KILL").unwrap();
        assert!(term < kill, "{script}");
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
