//! The launcher's command line: `confine --profile cas -- <cpu s> <memory MiB> <wall s>
//! <program> [args...]`, shared by every OS so the parser is tested everywhere.
//!
//! Before `--` the only argument is `--profile cas`: an unknown profile, another option or a
//! stray word is refused. After it come the three per-call limits (the launch configuration the
//! broker builds its workers' limits from) and the program (the managed base interpreter, an
//! absolute path) with the front's arguments, which the launcher passes on untouched.

use std::ffi::OsString;
use std::path::PathBuf;

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherArgs {
    /// The CPU limit of a worker's call, in seconds.
    pub cpu_seconds: u32,
    /// The memory limit of a worker's call, in MiB.
    pub memory_mib: u32,
    /// The wall-clock limit of a worker's call, in seconds.
    pub wall_seconds: u32,
    /// The front's program.
    pub program: PathBuf,
    /// The front's arguments after the program.
    pub args: Vec<OsString>,
}

/// The arguments (after `confine`) as the launcher reads them, or why they are refused.
pub fn parse_launcher_args<I>(args: I) -> Result<LauncherArgs, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut args = args.into_iter();
    let mut before: Vec<OsString> = Vec::new();
    for arg in args.by_ref() {
        if arg == "--" {
            break;
        }
        before.push(arg);
        if before.len() > 2 {
            return Err("only `--profile cas` may come before `--`".into());
        }
    }
    match before.as_slice() {
        [flag, profile] if flag == "--profile" && profile == "cas" => {}
        [flag, profile] if flag == "--profile" => {
            return Err(format!("unknown profile {}", profile.to_string_lossy()));
        }
        _ => return Err("only `--profile cas` may come before `--`".into()),
    }
    let mut number = |name: &str| -> Result<u32, String> {
        let text = args.next().ok_or_else(|| format!("{name} is missing"))?;
        let text = text.to_str().unwrap_or_default();
        if text.is_empty() || text.len() > 6 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(format!("{name} is not a number"));
        }
        text.parse().map_err(|_| format!("{name} is not a number"))
    };
    let cpu_seconds = number("the CPU limit")?;
    let memory_mib = number("the memory limit")?;
    let wall_seconds = number("the wall clock")?;
    let program = PathBuf::from(args.next().ok_or("the program is missing")?);
    if !program.is_absolute() {
        return Err("the program must be an absolute path".into());
    }
    Ok(LauncherArgs {
        cpu_seconds,
        memory_mib,
        wall_seconds,
        program,
        args: args.collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<LauncherArgs, String> {
        parse_launcher_args(args.iter().map(OsString::from))
    }

    #[cfg(windows)]
    const PROGRAM: &str = "C:\\env\\python.exe";
    #[cfg(not(windows))]
    const PROGRAM: &str = "/env/python";

    #[test]
    fn a_well_formed_command_line_is_read() {
        let parsed = parse(&[
            "--profile",
            "cas",
            "--",
            "15",
            "1024",
            "20",
            PROGRAM,
            "-I",
            "-m",
            "x",
        ])
        .unwrap();
        assert_eq!(parsed.cpu_seconds, 15);
        assert_eq!(parsed.memory_mib, 1024);
        assert_eq!(parsed.wall_seconds, 20);
        assert_eq!(parsed.program, PathBuf::from(PROGRAM));
        assert_eq!(
            parsed.args,
            [
                OsString::from("-I"),
                OsString::from("-m"),
                OsString::from("x")
            ]
        );
    }

    #[test]
    fn an_unknown_profile_is_refused() {
        let error = parse(&["--profile", "other", "--", "1", "64", "1", PROGRAM]).unwrap_err();
        assert!(error.contains("unknown profile"), "{error}");
    }

    #[test]
    fn any_argument_before_the_separator_but_the_profile_is_refused() {
        for args in [
            &["--", "15", "1024", "20", PROGRAM][..],
            &[
                "--profile",
                "cas",
                "--verbose",
                "--",
                "15",
                "1024",
                "20",
                PROGRAM,
            ],
            &[
                "--root",
                "x",
                "--profile",
                "cas",
                "--",
                "15",
                "1024",
                "20",
                PROGRAM,
            ],
            &["--profile", "--", "15", "1024", "20", PROGRAM],
            &["--profile=cas", "--", "15", "1024", "20", PROGRAM],
            &["cas", "--", "15", "1024", "20", PROGRAM],
            &["--profile", "cas"],
            &[],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn bad_limits_or_a_relative_program_are_refused() {
        for args in [
            &["--profile", "cas", "--", "x", "64", "1", PROGRAM][..],
            &["--profile", "cas", "--", "-1", "64", "1", PROGRAM],
            &["--profile", "cas", "--", "1", "64"],
            &["--profile", "cas", "--", "1", "64", "1"],
            &["--profile", "cas", "--", "1", "64", "1", "python.exe"],
            &["--profile", "cas", "--", "1", "64", "1", "..\\python.exe"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}
