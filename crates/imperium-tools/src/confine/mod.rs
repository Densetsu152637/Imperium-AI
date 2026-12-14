//! The fixed allowlist confinement profile for built-in servers that touch no workspace (the
//! CAS server). It is OS-sandbox technology (bubblewrap on Linux, Seatbelt on macOS) but, unlike
//! the commands' OS tier ([`crate::Sandbox`]), it starts from nothing: the process and every
//! process it starts get read and execute access to one environment folder (and, on Linux, the
//! system library folders), a private temporary folder and a minimal environment. They get no
//! workspace, no network, no home folder, no configuration or data folder beyond the root, and
//! none of the launcher's environment.
//!
//! The profile ignores the session's isolation tier, network setting and folders, and it fails
//! closed: where the sandbox cannot run, [`available`] says why and [`launch`] refuses; nothing
//! here ever starts a program unconfined. Windows has its own implementation (not here yet).

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

mod linux;
mod macos;

/// The fixed absolute paths the OS sandbox programs are looked for at, never `PATH`: the commands'
/// OS tier ([`crate::Sandbox`]) and its probe ([`crate::probe_os_tier`]) use them too, so the
/// program that was probed is the program that runs.
pub(crate) use linux::locate as locate_bwrap;
pub(crate) use macos::SANDBOX_EXEC;

/// What a confined process may see: the environment root (read and execute), a private temporary
/// folder and a minimal environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    root: PathBuf,
    temp: PathBuf,
    env: Vec<(String, String)>,
}

impl Profile {
    /// A profile over the environment folder `root`, with `temp` as the private temporary folder
    /// on macOS (on Linux the sandbox's own empty `/tmp` is used and `temp` is not mounted). Both
    /// are resolved through links when they exist, so a rule written for one matches the other
    /// (a folder that does not exist yet is resolved through its nearest existing parent: on
    /// macOS `/var` is a link to `/private/var` and Seatbelt matches the resolved path).
    /// The environment is `PATH` (the environment's own `bin` folder only) and `LANG`.
    pub fn new(root: impl AsRef<Path>, temp: impl AsRef<Path>) -> Self {
        let root = resolve(root.as_ref());
        let env = vec![
            ("PATH".to_owned(), root.join("bin").display().to_string()),
            ("LANG".to_owned(), "C.UTF-8".to_owned()),
        ];
        Profile {
            root,
            temp: resolve(temp.as_ref()),
            env,
        }
    }

    /// The environment folder, readable and executable inside.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The private temporary folder (macOS; see [`Profile::new`]).
    pub fn temp(&self) -> &Path {
        &self.temp
    }

    /// The minimal environment, without the `TMPDIR` the launch adds.
    pub fn env(&self) -> &[(String, String)] {
        &self.env
    }
}

/// `path` with links resolved: the whole path if it exists, else its nearest existing parent
/// resolved and the rest appended as written. Only on Unix, where the sandboxes run.
fn resolve(path: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
        let mut at = path;
        loop {
            if let Ok(real) = std::fs::canonicalize(at) {
                return missing.iter().rev().fold(real, |acc, part| acc.join(part));
            }
            match (at.parent(), at.file_name()) {
                (Some(parent), Some(name)) => {
                    missing.push(name);
                    at = parent;
                }
                _ => return path.to_path_buf(),
            }
        }
    }
    #[cfg(not(unix))]
    path.to_path_buf()
}

/// Why the sandbox cannot run here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable {
    pub reason: String,
}

impl Unavailable {
    pub(crate) fn new(reason: impl Into<String>) -> Self {
        Unavailable {
            reason: reason.into(),
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the confinement sandbox is unavailable: {}", self.reason)
    }
}

impl std::error::Error for Unavailable {}

/// A command line that runs a program inside the sandbox. The launching process starts
/// `program` with `args`, an empty environment plus `env`, and `cwd` as its working folder;
/// [`Launch::into_command`] does exactly that. The sandbox cleans the program's environment
/// itself, so a caller that forgets to clear its own still leaks nothing into the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    pub cwd: PathBuf,
}

impl Launch {
    /// The command, started with an empty environment plus [`Launch::env`].
    pub fn into_command(self) -> Command {
        let mut command = Command::new(self.program);
        command
            .args(self.args)
            .env_clear()
            .envs(self.env)
            .current_dir(self.cwd);
        command
    }
}

/// Whether the sandbox can run here: the launcher exists and starts a sandbox that runs a
/// trivial program (on Ubuntu 24.04, an AppArmor restriction of unprivileged user namespaces
/// makes `bwrap` fail unless it has a profile). An error carries the reason.
pub fn available() -> Result<(), Unavailable> {
    if cfg!(target_os = "linux") {
        linux::available()
    } else if cfg!(target_os = "macos") {
        macos::available()
    } else {
        Err(no_profile())
    }
}

fn no_profile() -> Unavailable {
    Unavailable::new("this operating system has no confinement profile yet")
}

/// The command line that runs `program` (inside `profile`'s root, an absolute path) with `args`
/// in the sandbox. It never returns an unconfined command: where the sandbox cannot be built,
/// it is an error.
pub fn launch(
    profile: &Profile,
    program: impl AsRef<Path>,
    args: impl IntoIterator<Item = impl Into<OsString>>,
) -> Result<Launch, Unavailable> {
    let program = program.as_ref();
    // `starts_with` compares components lexically, so `<root>/../bin/sh` would pass it.
    let escapes = program
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir));
    if !program.is_absolute() || escapes || !program.starts_with(profile.root()) {
        return Err(Unavailable::new(format!(
            "{} is not inside the environment root {}",
            program.display(),
            profile.root().display()
        )));
    }
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    if cfg!(target_os = "linux") {
        linux::launch(profile, program, &args)
    } else if cfg!(target_os = "macos") {
        macos::launch(profile, program, &args)
    } else {
        Err(no_profile())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_has_a_minimal_environment() {
        let profile = Profile::new("/opt/imperium/cas/env", "/opt/imperium/cas/tmp");
        let names: Vec<&str> = profile.env().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["PATH", "LANG"]);
        assert!(profile.env()[0].1.ends_with("bin"));
    }

    #[test]
    fn launch_refuses_a_program_outside_the_root() {
        let profile = Profile::new("/opt/imperium/cas/env", "/opt/imperium/cas/tmp");
        let error = launch(&profile, "/usr/bin/env", ["x"]).unwrap_err();
        assert!(error.reason.contains("not inside"), "{error}");
    }

    // Unix only: on Windows `/opt/...` is not absolute, so the test would pass for another reason.
    #[cfg(unix)]
    #[test]
    fn launch_refuses_a_program_that_climbs_out_of_the_root() {
        let profile = Profile::new("/opt/imperium/cas/env", "/opt/imperium/cas/tmp");
        let error = launch(&profile, "/opt/imperium/cas/env/../../bin/sh", ["x"]).unwrap_err();
        assert!(error.reason.contains("not inside"), "{error}");
    }

    #[test]
    fn into_command_clears_the_environment() {
        let launch = Launch {
            program: "/x/y".into(),
            args: vec!["a".into()],
            env: vec![("K".into(), "V".into())],
            cwd: "/".into(),
        };
        let command = launch.into_command();
        let envs: Vec<_> = command.get_envs().collect();
        assert_eq!(envs.len(), 1);
        assert_eq!(command.get_program(), "/x/y");
    }
}
