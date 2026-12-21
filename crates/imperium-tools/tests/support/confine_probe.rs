//! Test probe for the CAS confinement profile (`imperium_tools::confine`). Launched inside the
//! profile, it tries each thing the profile must refuse, prints one `name=outcome` line per
//! attempt, and then starts a copy of itself as a child (`--child`), which tries them again and
//! whose lines are printed with a `child.` prefix. Built only with `test-support`.
//!
//! On Windows the same probe has three roles. As `confine --profile cas -- ...` it is the
//! launcher (`imperium-core confine`, outside the AppContainer). Started by the launcher as the
//! front, it runs the attempts and then asks the broker for a worker; the broker starts this same
//! program as `-I -B -m imperium_cas.worker ...` (the CAS worker's command line), which reads the
//! attempts from its standard input, runs them and prints its report. Without the broker (the
//! baseline run) the front starts that worker itself.
//!
//! On Windows `--workers N` (front) asks the broker for N workers and reports `workers.started` and
//! `workers.refused`; `--hold 1` asks for one, prints `front.pid` and `worker.pid` and waits.
//!
//! Arguments (each repeatable, `NAME=VALUE`): `--read` (a file to read), `--write` (a file to
//! create; `@TEMP` stands for the `TEMP` variable), `--connect` (a TCP address), `--socket` (a Unix
//! socket path) or `--pipe` (a Windows named pipe), `--exec` (a program to start); `--env NAME` (a variable that must not be visible); `--landlock` (Linux: restrict
//! `execve` to this program and its ELF loader, the rule the CAS front applies). Outcomes are
//! `allowed` or `denied`, and `hidden` or `visible` for a variable. `env.names` lists the
//! variables the probe sees, `env.PWD` the working folder variable (when set) and `landlock`
//! says whether the rule was enforced.

#[cfg(not(any(unix, windows)))]
fn main() {
    eprintln!("confine-probe runs on Linux, macOS and Windows only");
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows::main()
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

#[cfg(windows)]
mod windows {
    use std::io::{BufRead, BufReader, Write as _};
    use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
    use std::process::{Command, ExitCode, Stdio};
    use std::time::Duration;

    use imperium_ipc::confine::BrokerClient;

    fn outcome<T, E>(result: Result<T, E>) -> &'static str {
        if result.is_ok() { "allowed" } else { "denied" }
    }

    fn split(value: &str) -> (&str, &str) {
        value.split_once('=').unwrap_or((value, ""))
    }

    /// A file attempt's `name=outcome` line and, when it was refused, a `name.error` line with
    /// the OS error code and the path it was made on, so a refusal says why and where.
    fn file<T>(lines: &mut Vec<String>, name: &str, path: &str, result: std::io::Result<T>) {
        lines.push(format!("{name}={}", outcome(result.as_ref())));
        if let Err(error) = result {
            let code = error
                .raw_os_error()
                .map_or_else(|| format!("{:?}", error.kind()), |code| code.to_string());
            lines.push(format!("{name}.error={code}:{path}"));
        }
    }

    pub(super) fn main() -> ExitCode {
        let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        // The launcher: the program the daemon starts (`imperium-core`) in the real product.
        if args.first().is_some_and(|arg| arg == "confine") {
            let code = imperium_tools::confine::run_launcher(args.into_iter().skip(1));
            return ExitCode::from(u8::try_from(code).unwrap_or(1));
        }
        let args: Vec<String> = args
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        // A worker: the CAS worker's command line.
        if args.starts_with(&["-I".to_owned(), "-B".to_owned(), "-m".to_owned()])
            && args
                .get(3)
                .is_some_and(|module| module == "imperium_cas.worker")
        {
            return worker();
        }
        front(&args)
    }

    /// Reads the attempts, one argument per line up to an empty line, runs them, prints the
    /// report.
    fn worker() -> ExitCode {
        let mut attempts: Vec<String> = Vec::new();
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else {
                return ExitCode::from(65);
            };
            if line.is_empty() {
                break;
            }
            attempts.push(line);
        }
        let mut out = std::io::stdout().lock();
        for line in attempt(&attempts) {
            let _ = writeln!(out, "{line}");
        }
        ExitCode::SUCCESS
    }

    /// The front: its own attempts, then a worker's, with the worker's lines prefixed `child.`.
    /// `--workers N` only asks the broker for N workers and counts how many it gave; `--hold 1`
    /// asks for one, prints the two PIDs and waits for ever (the launcher is then killed).
    fn front(args: &[String]) -> ExitCode {
        let value = |name: &str| {
            args.windows(2)
                .find(|pair| pair[0] == name)
                .map(|pair| pair[1].clone())
        };
        if let Some(count) = value("--workers").and_then(|count| count.parse::<u32>().ok()) {
            return workers(count);
        }
        if value("--hold").is_some() {
            return hold();
        }
        let threads = threads();
        let mut lines = attempt(args);
        lines.extend(child(args, &threads));
        let mut out = std::io::stdout().lock();
        for line in lines {
            let _ = writeln!(out, "{line}");
        }
        ExitCode::SUCCESS
    }

    fn workers(count: u32) -> ExitCode {
        let Ok(mut broker) = BrokerClient::from_environment() else {
            return ExitCode::from(70);
        };
        let (mut started, mut refused) = (0u32, 0u32);
        let mut held = Vec::new();
        for _ in 0..count {
            match broker.spawn() {
                Ok(worker) => {
                    started += 1;
                    held.push(worker);
                }
                Err(_) => refused += 1,
            }
        }
        say(&format!("workers.started={started}"));
        say(&format!("workers.refused={refused}"));
        drop(held);
        ExitCode::SUCCESS
    }

    fn hold() -> ExitCode {
        let Ok(mut broker) = BrokerClient::from_environment() else {
            return ExitCode::from(70);
        };
        let Ok(worker) = broker.spawn() else {
            return ExitCode::from(71);
        };
        say(&format!("front.pid={}", std::process::id()));
        say(&format!("worker.pid={}", worker.pid));
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }

    fn say(line: &str) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    /// The ids of this process's primary thread and of a thread it starts now, which stays parked
    /// for the life of the process: a thread started after launch, as the CAS front's reply
    /// reader and run watchers are, gets its access list from the process's default, not from
    /// the one the launcher gave the process and its primary thread.
    fn threads() -> String {
        let main = imperium_ipc::confine::current_thread_id();
        let (sender, receiver) = std::sync::mpsc::channel();
        let started = std::thread::Builder::new()
            .name("parked".into())
            .spawn(move || {
                let _ = sender.send(imperium_ipc::confine::current_thread_id());
                loop {
                    std::thread::park();
                }
            });
        match started.ok().and_then(|_| receiver.recv().ok()) {
            Some(later) => format!("{main},{later}"),
            None => main.to_string(),
        }
    }

    /// Asks the broker for a worker (or, without one, starts it directly) and returns its report.
    /// `threads` (the front's thread ids) replaces `@THREADS` in the attempts it hands over.
    fn child(args: &[String], threads: &str) -> Vec<String> {
        let spawned = match BrokerClient::from_environment() {
            Ok(mut broker) => broker.spawn().ok().map(|worker| {
                // The worker's own handles; the broker's client must stay open while it works.
                (Some(broker), Some((worker.stdin, worker.stdout)), None)
            }),
            Err(_) => direct().map(|child| (None, None, Some(child))),
        };
        let Some((_broker, files, process)) = spawned else {
            return vec!["child.start=denied".to_owned()];
        };
        let (mut stdin, stdout): (Box<dyn std::io::Write>, Box<dyn std::io::Read>) =
            match (files, process) {
                (Some((stdin, stdout)), _) => (Box::new(stdin), Box::new(stdout)),
                (None, Some(mut process)) => {
                    let stdin = process
                        .stdin
                        .take()
                        .map(|pipe| Box::new(pipe) as Box<dyn std::io::Write>);
                    let stdout = process
                        .stdout
                        .take()
                        .map(|pipe| Box::new(pipe) as Box<dyn std::io::Read>);
                    match (stdin, stdout) {
                        (Some(stdin), Some(stdout)) => (stdin, stdout),
                        _ => return vec!["child.start=denied".to_owned()],
                    }
                }
                (None, None) => return vec!["child.start=denied".to_owned()],
            };
        let front = std::process::id().to_string();
        for arg in args {
            let arg = arg.replace("@FRONT", &front).replace("@THREADS", threads);
            let _ = writeln!(stdin, "{arg}");
        }
        let _ = writeln!(stdin);
        let _ = stdin.flush();
        drop(stdin);
        let mut lines = vec!["child.start=allowed".to_owned()];
        lines.extend(
            BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .map(|line| format!("child.{line}")),
        );
        lines
    }

    /// Without a broker: this program as a worker, started directly.
    fn direct() -> Option<std::process::Child> {
        Command::new(std::env::current_exe().ok()?)
            .args(["-I", "-B", "-m", "imperium_cas.worker"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .ok()
    }

    /// Every attempt in `args`, as `name=outcome` lines, after the environment's.
    fn attempt(args: &[String]) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut names: Vec<String> = std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().to_uppercase())
            .collect();
        names.sort();
        lines.push(format!("env.names={}", names.join(",")));
        let mut iter = args.iter();
        while let Some(flag) = iter.next() {
            let Some(value) = iter.next() else { break };
            let (name, target) = split(value);
            match flag.as_str() {
                "--read" => file(&mut lines, name, target, std::fs::read(target)),
                "--write" => {
                    let target = match std::env::var("TEMP") {
                        Ok(temp) => target.replace("@TEMP", &temp),
                        Err(_) => target.to_owned(),
                    };
                    let result = std::fs::write(&target, b"x");
                    file(&mut lines, name, &target, result);
                }
                "--connect" => lines.push(format!("{name}={}", connect(target))),
                "--pipe" => {
                    let result = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(target);
                    file(&mut lines, name, target, result);
                }
                "--exec" => lines.push(format!("{name}={}", exec(target))),
                // `@FRONT` is the front's own PID, filled in when the front hands the attempt to
                // its worker; the front itself skips it.
                "--openfront" if target != "@FRONT" => {
                    let outcome = target
                        .parse::<u32>()
                        .is_ok_and(imperium_ipc::confine::can_duplicate_handles_of);
                    lines.push(format!(
                        "{name}={}",
                        if outcome { "allowed" } else { "denied" }
                    ));
                }
                // The rights on the front's process (`@FRONT`) and threads (`@THREADS`, filled in
                // like `@FRONT`); `allowed` lists every right that was granted.
                "--openprocess" if target != "@FRONT" => {
                    let rights = target
                        .parse::<u32>()
                        .map(imperium_ipc::confine::process_rights_on)
                        .unwrap_or_default();
                    lines.push(format!("{name}={}", rights_outcome(&rights)));
                }
                "--openthreads" if target != "@THREADS" => {
                    let ids: Vec<u32> =
                        target.split(',').filter_map(|id| id.parse().ok()).collect();
                    let granted: Vec<String> = ids
                        .iter()
                        .map(|id| (id, imperium_ipc::confine::thread_rights_on(*id)))
                        .filter(|(_, rights)| !rights.is_empty())
                        .map(|(id, rights)| format!("{id}:{}", rights.join("+")))
                        .collect();
                    lines.push(format!(
                        "{name}={}",
                        if granted.is_empty() {
                            "denied".to_owned()
                        } else {
                            format!("allowed:{}", granted.join(";"))
                        }
                    ));
                    lines.push(format!("{name}.count={}", ids.len()));
                }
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
        lines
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

    /// `denied` when no right was granted, else `allowed:` and the granted rights.
    fn rights_outcome(rights: &[&str]) -> String {
        if rights.is_empty() {
            "denied".to_owned()
        } else {
            format!("allowed:{}", rights.join("+"))
        }
    }

    /// Whether a program can be started (and did start; its exit status does not matter).
    fn exec(program: &str) -> &'static str {
        outcome(
            Command::new(program)
                .args(["/c", "exit"])
                .stdin(Stdio::null())
                .output(),
        )
    }
}
