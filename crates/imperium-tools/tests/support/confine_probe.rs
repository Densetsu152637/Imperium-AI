//! Test probe for the CAS confinement profile (`imperium_tools::confine`). Launched inside the
//! profile, it tries each thing the profile must refuse, prints one `name=outcome` line per
//! attempt, and then starts a copy of itself as a child (`--child`), which tries them again and
//! whose lines are printed with a `child.` prefix. Built only with `test-support`.
//!
//! Arguments (each repeatable, `NAME=VALUE`): `--read` (a file to read), `--write` (a file to
//! create), `--connect` (a TCP address), `--socket` (a Unix socket path), `--exec` (a program to
//! start); `--env NAME` (a variable that must not be visible); `--landlock` (Linux: restrict
//! `execve` to this program and its ELF loader, the rule the CAS front applies). Outcomes are
//! `allowed` or `denied`, and `hidden` or `visible` for a variable. `env.names` lists the
//! variables the probe sees, `env.PWD` the working folder variable (when set) and `landlock`
//! says whether the rule was enforced.

#[cfg(not(unix))]
fn main() {
    eprintln!("confine-probe runs on Linux and macOS only");
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    unix::main()
}

#[cfg(unix)]
mod unix {
    use std::io::Write as _;
    use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
    use std::os::unix::net::UnixStream;
    use std::process::{Command, ExitCode};
    use std::time::Duration;

    fn outcome<T, E>(result: Result<T, E>) -> &'static str {
        if result.is_ok() { "allowed" } else { "denied" }
    }

    fn split(value: &str) -> (&str, &str) {
        value.split_once('=').unwrap_or((value, ""))
    }

    pub(super) fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut lines: Vec<String> = Vec::new();
        let child = args.iter().any(|arg| arg == "--child");

        if args.iter().any(|arg| arg == "--landlock") {
            lines.push(format!("landlock={}", exec_rule::restrict_exec()));
        }

        let mut names: Vec<String> = std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        lines.push(format!("env.names={}", names.join(",")));
        if let Some(pwd) = std::env::var_os("PWD") {
            lines.push(format!("env.PWD={}", pwd.to_string_lossy()));
        }

        let mut iter = args.iter();
        while let Some(flag) = iter.next() {
            if matches!(flag.as_str(), "--landlock" | "--child") {
                continue;
            }
            let Some(value) = iter.next() else { break };
            let (name, target) = split(value);
            match flag.as_str() {
                "--read" => lines.push(format!("{name}={}", outcome(std::fs::read(target)))),
                "--write" => {
                    lines.push(format!("{name}={}", outcome(std::fs::write(target, b"x"))));
                }
                "--connect" => lines.push(format!("{name}={}", connect(target))),
                "--socket" => {
                    lines.push(format!("{name}={}", outcome(UnixStream::connect(target))));
                }
                "--exec" => lines.push(format!("{name}={}", exec(target))),
                "--env" => {
                    let seen = std::env::var_os(value).is_some();
                    lines.push(format!(
                        "env.{value}={}",
                        if seen { "visible" } else { "hidden" }
                    ));
                }
                _ => {}
            }
        }

        if !child {
            lines.extend(run_child(&args));
        }
        let mut out = std::io::stdout().lock();
        for line in lines {
            let _ = writeln!(out, "{line}");
        }
        ExitCode::SUCCESS
    }

    fn connect(address: &str) -> &'static str {
        let Some(addr) = address
            .to_socket_addrs()
            .ok()
            .and_then(|mut addrs| addrs.next())
            .or_else(|| address.parse::<SocketAddr>().ok())
        else {
            return "denied";
        };
        outcome(TcpStream::connect_timeout(&addr, Duration::from_secs(3)))
    }

    /// Whether a program can be started (and did start; its exit status does not matter).
    fn exec(program: &str) -> &'static str {
        outcome(
            Command::new(program)
                .arg("--version")
                .stdin(std::process::Stdio::null())
                .output(),
        )
    }

    /// Starts a copy of this program as a child with `--child`, and returns its lines prefixed.
    fn run_child(args: &[String]) -> Vec<String> {
        let Ok(me) = std::env::current_exe() else {
            return vec!["child.start=denied".to_owned()];
        };
        let output = Command::new(me)
            .args(args)
            .arg("--child")
            .stdin(std::process::Stdio::null())
            .output();
        match output {
            Ok(output) => {
                let mut lines = vec!["child.start=allowed".to_owned()];
                lines.extend(
                    String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .map(|line| format!("child.{line}")),
                );
                lines
            }
            Err(_) => vec!["child.start=denied".to_owned()],
        }
    }

    #[cfg(target_os = "linux")]
    mod exec_rule {
        use std::path::PathBuf;

        use landlock::{
            AccessFs, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus,
        };

        /// The interpreter named by the ELF header's `PT_INTERP` (the kernel also opens it for
        /// execution, so the rule must allow it); `None` for a static program.
        fn elf_interpreter(path: &str) -> Option<PathBuf> {
            let bytes = std::fs::read(path).ok()?;
            let u16_at =
                |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
            let u32_at =
                |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
            let u64_at =
                |at: usize| Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?));
            if bytes.get(..4)? != b"\x7fELF" || *bytes.get(4)? != 2 || *bytes.get(5)? != 1 {
                return None;
            }
            let table = usize::try_from(u64_at(0x20)?).ok()?;
            let size = usize::from(u16_at(0x36)?);
            let count = usize::from(u16_at(0x38)?);
            for index in 0..count {
                let header = table + index * size;
                if u32_at(header)? == 3 {
                    let offset = usize::try_from(u64_at(header + 8)?).ok()?;
                    let length = usize::try_from(u64_at(header + 32)?).ok()?;
                    let name = bytes.get(offset..offset + length)?;
                    let name = name.split(|byte| *byte == 0).next()?;
                    return Some(PathBuf::from(String::from_utf8_lossy(name).into_owned()));
                }
            }
            None
        }

        /// Handles `execve` and allows it only for this program and its ELF loader.
        pub(super) fn restrict_exec() -> &'static str {
            let Ok(me) = std::env::current_exe() else {
                return "error";
            };
            let mut allowed = vec![me.clone()];
            allowed.extend(elf_interpreter(&me.display().to_string()));
            let result = (|| -> Result<_, Box<dyn std::error::Error>> {
                let mut created = Ruleset::default()
                    .handle_access(AccessFs::Execute)?
                    .create()?;
                for path in &allowed {
                    created = created
                        .add_rule(PathBeneath::new(PathFd::new(path)?, AccessFs::Execute))?;
                }
                Ok(created.restrict_self()?)
            })();
            match result {
                Ok(status) => match status.ruleset {
                    RulesetStatus::FullyEnforced => "enforced",
                    RulesetStatus::PartiallyEnforced => "partial",
                    RulesetStatus::NotEnforced => "none",
                },
                Err(_) => "error",
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    mod exec_rule {
        pub(super) fn restrict_exec() -> &'static str {
            "none"
        }
    }
}
