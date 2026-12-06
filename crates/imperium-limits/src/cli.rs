//! The `limit` command: the hidden subcommand of `imperium-core` and the `imperium-limit`
//! binary. It has two forms.
//!
//! - **Standalone** (any OS): `limit --memory 4G [--processes N] [--tasks N] [--cpu P] --
//!   PROGRAM ARGS...` runs one command in a unit and returns its exit code. It does not `exec`:
//!   it stays as the supervising parent, because there is no daemon to enforce the caps where the
//!   OS cannot (a poll on macOS and without a delegated cgroup, the job on Windows), forwards
//!   Ctrl+C and termination, and stops everything the command started when it ends. The
//!   repository's check scripts use it, so a runaway test is stopped whoever runs it.
//! - **Unit launcher** (Linux): the internal form [`crate::launcher`] implements, which the
//!   daemon's units start through.
//!
//! A cap the host cannot enforce is said on stderr, never dropped silently.

use std::ffi::OsString;
use std::process::ExitStatus;

use crate::{Caps, Class, Config, Ending, Limit, Limits, UnitSpec};

/// The exit code of a command a cap stopped. Not 137 (128 + SIGKILL): a command a person killed
/// must not read as one a cap stopped, and the notice on stderr says which cap.
pub const LIMITED: i32 = 99;

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
struct Standalone {
    memory: Option<u64>,
    processes: Option<u32>,
    tasks: Option<u32>,
    cpu: Option<u16>,
    program: OsString,
    args: Vec<OsString>,
}

/// `4G`, `512M`, `1T`, `64K`, `4096` (a bare number is MiB, as the settings are) as bytes.
fn parse_size(text: &str) -> Result<u64, String> {
    let lower = text.trim().to_ascii_lowercase();
    let lower = lower
        .strip_suffix("ib")
        .or(lower.strip_suffix('b'))
        .unwrap_or(&lower);
    let (digits, unit) = match lower.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => lower.split_at(at),
        None => (lower, "m"),
    };
    let number: u64 = digits
        .parse()
        .map_err(|_| format!("{text:?} is not a size (4G, 512M, or MiB)"))?;
    let shift = match unit {
        "k" => 10,
        "m" => 20,
        "g" => 30,
        "t" => 40,
        _ => return Err(format!("{text:?} is not a size (4G, 512M, or MiB)")),
    };
    number
        .checked_mul(1 << shift)
        .ok_or_else(|| format!("{text:?} is too large"))
}

fn parse(args: Vec<OsString>) -> Result<Standalone, String> {
    let mut out = Standalone {
        memory: None,
        processes: None,
        tasks: None,
        cpu: None,
        program: OsString::new(),
        args: Vec::new(),
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            out.program = args.next().ok_or("no program after --")?;
            out.args = args.collect();
            break;
        }
        let name = arg.to_string_lossy().into_owned();
        let mut value = || {
            args.next()
                .map(|value| value.to_string_lossy().into_owned())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        let count = |text: String| -> Result<u32, String> {
            text.parse()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("{name}: {text:?} is not a positive number"))
        };
        match name.as_str() {
            "--memory" => out.memory = Some(parse_size(&value()?)?),
            "--processes" => out.processes = Some(count(value()?)?),
            "--tasks" => out.tasks = Some(count(value()?)?),
            "--cpu" => {
                let percent = count(value()?)?;
                if percent > 100 {
                    return Err("--cpu is a percent of the whole machine, 1 to 100".to_owned());
                }
                out.cpu = Some(u16::try_from(percent).unwrap_or(100));
            }
            _ => return Err(format!("unknown option {name}")),
        }
    }
    if out.program.is_empty() {
        return Err(
            "usage: limit [--memory 4G] [--processes N] [--tasks N] [--cpu P] -- PROGRAM ARGS..."
                .to_owned(),
        );
    }
    if out.memory.is_none() && out.processes.is_none() && out.tasks.is_none() && out.cpu.is_none() {
        return Err("give at least one of --memory, --processes, --tasks, --cpu".to_owned());
    }
    Ok(out)
}

/// Whether `args` (before `--`) are the internal unit launcher's.
#[cfg(target_os = "linux")]
fn is_launcher(args: &[OsString]) -> bool {
    args.iter().take_while(|arg| *arg != "--").any(|arg| {
        matches!(
            arg.to_str(),
            Some("--class" | "--cgroup" | "--rlimit-data" | "--oom-adj")
        )
    })
}

/// Runs the command. `launcher_args` are the arguments that reach this entry point again when
/// the program is started as a Linux launcher (the `limit` subcommand of `imperium-core`; none
/// for the `imperium-limit` binary). Returns the exit code.
#[must_use]
pub fn run(args: Vec<OsString>, launcher_args: &[OsString]) -> i32 {
    #[cfg(target_os = "linux")]
    if is_launcher(&args) {
        return crate::launcher::run(args);
    }
    let options = match parse(args) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("imperium limit: {err}");
            return 2;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("imperium limit: {err}");
            return 2;
        }
    };
    runtime.block_on(standalone(options, launcher_args))
}

fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
            .unwrap_or(1)
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(1)
    }
}

/// Waits for a signal that ends the launcher (Ctrl+C, and on Unix SIGTERM, SIGHUP and SIGQUIT)
/// and returns its number.
#[cfg(unix)]
async fn interrupted() -> i32 {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate());
    let mut hup = signal(SignalKind::hangup());
    let mut quit = signal(SignalKind::quit());
    let mut int = signal(SignalKind::interrupt());
    async fn next(stream: &mut std::io::Result<tokio::signal::unix::Signal>) {
        match stream {
            Ok(stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    }
    tokio::select! {
        () = next(&mut term) => 15,
        () = next(&mut hup) => 1,
        () = next(&mut quit) => 3,
        () = next(&mut int) => 2,
    }
}

#[cfg(not(unix))]
async fn interrupted() -> i32 {
    let _ = tokio::signal::ctrl_c().await;
    2
}

async fn standalone(options: Standalone, launcher_args: &[OsString]) -> i32 {
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut config = Config::default();
    #[allow(unused_mut)]
    let mut notes: Vec<String> = Vec::new();
    #[cfg(target_os = "linux")]
    {
        let outcome = crate::delegation::bootstrap_for(
            std::env::var_os("IMPERIUM_CGROUP_ROOT").map(Into::into),
        );
        config.cgroup_root = outcome.root;
        config.launcher = std::env::current_exe().ok().map(|program| crate::Launcher {
            program,
            args: launcher_args.to_vec(),
        });
        notes.extend(outcome.reasons);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = launcher_args;
    let limits = match Limits::new(config) {
        Ok(limits) => limits,
        Err(err) => {
            eprintln!("imperium limit: {err}");
            return 125;
        }
    };
    let caps = Caps {
        memory_bytes: options.memory,
        processes: options.processes,
        // `pids.max` counts threads too: sixteen tasks to a process unless said.
        tasks: options
            .tasks
            .or_else(|| options.processes.map(|n| n.saturating_mul(16))),
        cpu_percent: options.cpu,
    };
    let spec = UnitSpec {
        class: Class::Command,
        caps,
        session: None,
        label: options.program.to_string_lossy().into_owned(),
    };
    let mut command = match limits.command(spec, &options.program) {
        Ok(command) => command,
        Err(err) => {
            eprintln!("imperium limit: {err}");
            return 125;
        }
    };
    command.args(&options.args);
    let mut unit = match command.spawn() {
        Ok(unit) => unit,
        Err(err) => {
            eprintln!(
                "imperium limit: {}: {err}",
                options.program.to_string_lossy()
            );
            return 125;
        }
    };
    let not_enforced = unit.not_enforced();
    eprintln!(
        "imperium limit: {}{}{}",
        limits.mechanism().as_str(),
        describe(&caps),
        if not_enforced.is_empty() {
            String::new()
        } else {
            format!(
                "; not enforced here: {}",
                not_enforced
                    .iter()
                    .map(|l| l.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    );
    for note in &notes {
        eprintln!("imperium limit: no cgroup unit ({note})");
    }
    let mut interrupted_by = None;
    let ending = tokio::select! {
        ending = unit.ended() => ending,
        signal = interrupted() => {
            interrupted_by = Some(signal);
            unit.stop();
            unit.ended().await
        }
    };
    // Whatever the command left running goes with it.
    unit.stop();
    let _ = unit.finished().await;
    match ending {
        Ending::Limited { limit, value, peak } => {
            eprintln!("imperium limit: {}", notice(limit, value, peak));
            LIMITED
        }
        Ending::Exited(status) => exit_code(status),
        // Stopped by a signal to the launcher: 128 plus its number, as a shell reports it.
        Ending::Stopped(status) => interrupted_by.map_or_else(|| exit_code(status), |n| 128 + n),
    }
}

fn describe(caps: &Caps) -> String {
    let mut out = String::new();
    if let Some(bytes) = caps.memory_bytes {
        out.push_str(&format!(", memory {} MiB", bytes >> 20));
    }
    if let Some(n) = caps.processes {
        out.push_str(&format!(", {n} processes"));
    }
    if let Some(n) = caps.tasks {
        out.push_str(&format!(", {n} tasks"));
    }
    if let Some(p) = caps.cpu_percent {
        out.push_str(&format!(", cpu {p}%"));
    }
    out
}

/// What a stopped command is told, with the cap and the peak.
fn notice(limit: Limit, value: u64, peak: u64) -> String {
    let (what, show): (&str, fn(u64) -> String) = if matches!(
        limit,
        Limit::Memory | Limit::SessionMemory | Limit::TotalMemory
    ) {
        ("memory", |bytes| format!("{} MiB", bytes >> 20))
    } else {
        ("process", |n| n.to_string())
    };
    format!(
        "stopped: {what} limit ({}) {} reached (peak {}); the command and everything it started were stopped",
        limit.as_str(),
        show(value),
        show(peak)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn sizes_take_a_unit_and_a_bare_number_is_mib() {
        assert_eq!(parse_size("4G").unwrap(), 4 << 30);
        assert_eq!(parse_size("512m").unwrap(), 512 << 20);
        assert_eq!(parse_size("2GiB").unwrap(), 2 << 30);
        assert_eq!(parse_size("4096").unwrap(), 4096 << 20);
        assert_eq!(parse_size("1T").unwrap(), 1 << 40);
        assert!(parse_size("lots").is_err());
        assert!(parse_size("4X").is_err());
        assert!(parse_size("").is_err());
    }

    #[test]
    fn the_command_line_names_caps_and_a_program() {
        let options = parse(args(&[
            "--memory",
            "4G",
            "--processes",
            "256",
            "--cpu",
            "50",
            "--",
            "uv",
            "run",
            "pytest",
        ]))
        .unwrap();
        assert_eq!(options.memory, Some(4 << 30));
        assert_eq!(options.processes, Some(256));
        assert_eq!(options.cpu, Some(50));
        assert_eq!(options.program, "uv");
        assert_eq!(options.args, args(&["run", "pytest"]));
    }

    #[test]
    fn a_bad_command_line_is_refused() {
        assert!(parse(args(&["--memory", "4G"])).is_err(), "no program");
        assert!(parse(args(&["--", "uv"])).is_err(), "no cap");
        assert!(parse(args(&["--memory", "1G", "--cpu", "300", "--", "x"])).is_err());
        assert!(parse(args(&["--bogus", "--", "x"])).is_err());
        assert!(parse(args(&["--memory", "--", "x"])).is_err());
    }
}
