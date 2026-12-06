//! The Linux backend: bubblewrap with an allow list.
//!
//! Unlike the `os` tier, which binds the whole filesystem read-only, this builder starts from an
//! empty root and adds the system's program folders read-only, a minimal `/dev` and `/proc`, the
//! run's `workspace/` and `home/` each at its own path, its `tmp/` at `/tmp`, and the read
//! grants. Nothing under `/home`, `/root`, `/run`, `/var` or any other `/tmp` entry exists in it,
//! and the run folder itself (the manifest and the lock) is never bound.
//!
//! bubblewrap is started through a short shell wrapper that the host's `/bin/sh` runs with an
//! empty environment, for three things bubblewrap cannot do itself and the standard library
//! cannot do without `unsafe`: set `RLIMIT_FSIZE` (so one file cannot pass the disk cap and the
//! write fails with `EFBIG`, not a signal), open the seccomp program on a descriptor bubblewrap
//! reads, and leave bubblewrap a child rather than the group leader (it cannot `setsid` as one).
//! The memory and process caps come from the `imperium-limits` unit the caller starts this
//! command in, and the cgroup it joins is inherited by everything in the sandbox.

use std::{
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use crate::{
    Backend, Probe, ProbeReason, Run, RunRoot, SandboxError, SandboxSpec, seccomp,
    system_program_folders,
};

/// The descriptor bubblewrap reads its seccomp program from.
const SECCOMP_FD: &str = "9";

/// The shell wrapper's script. Arguments: the file-size limit in 512-byte blocks (`0`: none), the
/// seccomp program's path (`-`: none), then bubblewrap and its arguments. A limit that cannot be
/// set refuses the start; nothing runs uncapped. `SIGXFSZ` (25) is ignored, which the sandboxed
/// programs inherit, so a write past the limit fails with `EFBIG`.
const WRAPPER: &str = r#"if [ "$1" != 0 ]; then ulimit -f "$1" || exit 125; fi
trap '' 25
filter=$2
shift 2
if [ "$filter" = - ]; then "$@"; else "$@" 9<"$filter"; fi"#;

/// bubblewrap's version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BubblewrapVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl BubblewrapVersion {
    /// Reads `bubblewrap 0.6.1` (or `bwrap 0.9.0`).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let number = text.split_whitespace().last()?;
        let mut parts = number.split('.').map(|part| part.parse::<u32>().ok());
        Some(Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next().flatten().unwrap_or(0),
        })
    }

    /// Whether bubblewrap has `--disable-userns` (0.8 and later).
    #[must_use]
    pub fn has_disable_userns(self) -> bool {
        (self.major, self.minor) >= (0, 8)
    }
}

impl std::fmt::Display for BubblewrapVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The bubblewrap backend.
#[derive(Clone, Debug)]
pub struct Bubblewrap {
    program: Option<PathBuf>,
    version: Option<BubblewrapVersion>,
    system_folders: Vec<PathBuf>,
    /// Where the probe makes its scratch run.
    root: RunRoot,
}

fn find_program(name: &str, search: Option<&OsStr>) -> Option<PathBuf> {
    let search = search
        .map(OsStr::to_owned)
        .or_else(|| std::env::var_os("PATH"))?;
    std::env::split_paths(&search)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

impl Bubblewrap {
    /// Looks for `bwrap` on `PATH`.
    #[must_use]
    pub fn discover(root: RunRoot) -> Self {
        Self::discover_in(root, None)
    }

    /// Looks for `bwrap` on `search` (a `PATH`-shaped list; the process's own `PATH` when
    /// `None`). A test seam for "bubblewrap is not installed".
    #[must_use]
    pub fn discover_in(root: RunRoot, search: Option<&OsStr>) -> Self {
        let program = find_program("bwrap", search);
        let version = program.as_deref().and_then(read_version);
        Self {
            program,
            version,
            system_folders: system_program_folders(),
            root,
        }
    }

    #[must_use]
    pub fn version(&self) -> Option<BubblewrapVersion> {
        self.version
    }

    /// The system program folders bound read-only (a test seam).
    #[must_use]
    pub fn with_system_folders(mut self, folders: Vec<PathBuf>) -> Self {
        self.system_folders = folders;
        self
    }

    /// The arguments `bwrap` takes for `spec` (everything before the program), without the
    /// seccomp option, which depends on a file the command writes.
    ///
    /// # Errors
    ///
    /// A spec bubblewrap cannot express: a relative path, a grant that is or holds the run folder,
    /// a run folder under `/tmp` (the run's own `tmp/` is mounted over `/tmp`, which would hide
    /// the workspace and home bound beneath it).
    pub fn arguments(&self, spec: &SandboxSpec) -> Result<Vec<OsString>, SandboxError> {
        let run = &spec.run;
        for path in [&run.folder, &run.workspace, &run.home, &run.tmp, &spec.cwd] {
            if !path.is_absolute() {
                return Err(SandboxError::Invalid(format!(
                    "{} is not an absolute path",
                    path.display()
                )));
            }
        }
        if !spec.cwd.starts_with(&run.workspace) {
            return Err(SandboxError::Invalid(format!(
                "the working folder {} is not inside the run's workspace",
                spec.cwd.display()
            )));
        }
        if run.workspace.starts_with("/tmp") || run.home.starts_with("/tmp") {
            return Err(SandboxError::Invalid(format!(
                "the run folder {} is under /tmp, which the sandbox replaces with the run's own \
                 tmp folder; set the sandbox root to a folder on disk",
                run.folder.display()
            )));
        }
        for grant in &spec.read_grants {
            if !grant.is_absolute() {
                return Err(SandboxError::Invalid(format!(
                    "the read grant {} is not an absolute path",
                    grant.display()
                )));
            }
            if run.folder.starts_with(grant) || grant.starts_with(&run.folder) {
                return Err(SandboxError::GrantRefused {
                    path: grant.clone(),
                    reason: "it is or holds a run folder".to_owned(),
                });
            }
        }

        let mut args: Vec<OsString> = Vec::new();
        let mut push = |parts: &[&OsStr]| args.extend(parts.iter().map(|part| (*part).to_owned()));
        push(&["--unshare-all".as_ref()]);
        if spec.network {
            push(&["--share-net".as_ref()]);
        }
        push(&[
            "--die-with-parent".as_ref(),
            "--new-session".as_ref(),
            "--cap-drop".as_ref(),
            "ALL".as_ref(),
        ]);
        if self
            .version
            .is_some_and(BubblewrapVersion::has_disable_userns)
        {
            push(&["--disable-userns".as_ref()]);
        }
        push(&["--clearenv".as_ref()]);
        for (name, value) in &spec.env {
            // The run's tmp/ is /tmp inside.
            let value: &OsStr = if ["TMPDIR", "TEMP", "TMP"]
                .iter()
                .any(|tmp| name.to_string_lossy().eq_ignore_ascii_case(tmp))
            {
                "/tmp".as_ref()
            } else {
                value
            };
            push(&["--setenv".as_ref(), name, value]);
        }
        for folder in &self.system_folders {
            match fs::read_link(folder) {
                // `/bin` → `usr/bin` and the like: the same link in the new root.
                Ok(target) => push(&["--symlink".as_ref(), target.as_ref(), folder.as_ref()]),
                Err(_) => push(&["--ro-bind".as_ref(), folder.as_ref(), folder.as_ref()]),
            }
        }
        push(&[
            "--dev".as_ref(),
            "/dev".as_ref(),
            "--proc".as_ref(),
            "/proc".as_ref(),
        ]);
        push(&[
            "--bind".as_ref(),
            run.workspace.as_ref(),
            run.workspace.as_ref(),
        ]);
        push(&["--bind".as_ref(), run.home.as_ref(), run.home.as_ref()]);
        push(&["--bind".as_ref(), run.tmp.as_ref(), "/tmp".as_ref()]);
        for grant in &spec.read_grants {
            push(&["--ro-bind".as_ref(), grant.as_ref(), grant.as_ref()]);
        }
        push(&["--chdir".as_ref(), spec.cwd.as_ref()]);
        Ok(args)
    }
}

fn read_version(program: &Path) -> Option<BubblewrapVersion> {
    let output = Command::new(program)
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .ok()?;
    BubblewrapVersion::parse(String::from_utf8_lossy(&output.stdout).trim())
}

/// `ulimit -f` counts 512-byte blocks in `sh`.
fn blocks(bytes: u64) -> u64 {
    bytes.div_ceil(512)
}

impl Backend for Bubblewrap {
    fn name(&self) -> &'static str {
        "bwrap"
    }

    fn probe(&self) -> Probe {
        if !cfg!(target_os = "linux") {
            return Probe::Unavailable(ProbeReason::Other(
                "bubblewrap runs on Linux only".to_owned(),
            ));
        }
        if self.program.is_none() {
            return Probe::Unavailable(ProbeReason::BubblewrapMissing);
        }
        let Some(truth) = ["/usr/bin/true", "/bin/true"]
            .iter()
            .map(PathBuf::from)
            .find(|path| path.exists())
        else {
            return Probe::Unavailable(ProbeReason::Other(
                "no `true` program in the system folders".to_owned(),
            ));
        };
        let run = match Run::create(&self.root) {
            Ok(run) => run,
            Err(error) => {
                return Probe::Unavailable(ProbeReason::Other(format!(
                    "cannot make a scratch run for the probe: {error}"
                )));
            }
        };
        let mut spec = SandboxSpec::new(run.paths().clone(), truth.into(), Vec::new());
        spec.disk_cap_bytes = 1 << 20;
        let outcome = self
            .command(&spec)
            .map_err(|error| ProbeReason::Other(error.to_string()))
            .and_then(|mut command| {
                command
                    .stdin(Stdio::null())
                    .output()
                    .map_err(|error| ProbeReason::Other(format!("cannot start it: {error}")))
            });
        drop(run);
        match outcome {
            Ok(output) if output.status.success() => Probe::Available {
                backend: self.name().to_owned(),
                version: self.version.map(|version| version.to_string()),
            },
            Ok(output) => Probe::Unavailable(classify(&String::from_utf8_lossy(&output.stderr))),
            Err(reason) => Probe::Unavailable(reason),
        }
    }

    fn command(&self, spec: &SandboxSpec) -> Result<Command, SandboxError> {
        let Some(bwrap) = &self.program else {
            return Err(SandboxError::Unavailable(ProbeReason::BubblewrapMissing));
        };
        let mut args = self.arguments(spec)?;
        // A version that cannot refuse nested user namespaces by itself needs the filter.
        let mut filter = OsString::from("-");
        if !self
            .version
            .is_some_and(BubblewrapVersion::has_disable_userns)
        {
            let Some(program) = seccomp::nested_userns_filter() else {
                return Err(SandboxError::Unavailable(ProbeReason::Other(
                    "this bubblewrap has no --disable-userns and the seccomp filter is not \
                     written for this architecture"
                        .to_owned(),
                )));
            };
            // In the run folder, outside every bound folder.
            let path = spec.run.folder.join("userns.bpf");
            fs::write(&path, program)
                .map_err(|error| SandboxError::io("writing the seccomp program", error))?;
            filter = path.into_os_string();
            args.splice(0..0, ["--seccomp".into(), SECCOMP_FD.into()]);
        }
        let mut command = Command::new("/bin/sh");
        command
            .env_clear()
            .args(["-c", WRAPPER, "sh"])
            .arg(blocks(spec.disk_cap_bytes).to_string())
            .arg(filter)
            .arg(bwrap)
            .args(args)
            .arg("--")
            .arg(&spec.program)
            .args(&spec.args);
        Ok(command)
    }
}

/// Why bubblewrap's own message says it could not start.
fn classify(stderr: &str) -> ProbeReason {
    let line = stderr
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    let refused = [
        "namespace",
        "uid map",
        "Operation not permitted",
        "Permission denied",
    ];
    if refused.iter().any(|needle| stderr.contains(needle)) {
        ProbeReason::UserNamespacesRefused(line.to_owned())
    } else {
        ProbeReason::Other(format!("bubblewrap failed: {line}"))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::run::RunPaths;

    fn spec(root: &str) -> SandboxSpec {
        let folder = PathBuf::from(root).join("abc");
        let run = RunPaths {
            workspace: folder.join("workspace"),
            home: folder.join("home"),
            tmp: folder.join("tmp"),
            folder,
        };
        let mut spec = SandboxSpec::new(run, "sh".into(), vec!["-c".into(), "true".into()]);
        spec.env = vec![
            ("PATH".into(), "/usr/bin".into()),
            ("TMPDIR".into(), "/anywhere".into()),
        ];
        spec
    }

    fn backend(version: Option<&str>) -> Bubblewrap {
        Bubblewrap {
            program: Some(PathBuf::from("/usr/bin/bwrap")),
            version: version.and_then(BubblewrapVersion::parse),
            system_folders: vec![PathBuf::from("/usr"), PathBuf::from("/etc")],
            root: RunRoot::new(PathBuf::from("/var/empty")),
        }
    }

    fn text(args: &[OsString]) -> String {
        args.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn versions_parse() {
        let parsed = BubblewrapVersion::parse("bubblewrap 0.6.1").unwrap();
        assert_eq!(parsed.to_string(), "0.6.1");
        assert!(!parsed.has_disable_userns());
        assert!(
            BubblewrapVersion::parse("bubblewrap 0.8.0")
                .unwrap()
                .has_disable_userns()
        );
        assert!(
            BubblewrapVersion::parse("bwrap 0.11")
                .unwrap()
                .has_disable_userns()
        );
        assert!(
            BubblewrapVersion::parse("bubblewrap 1.0.0")
                .unwrap()
                .has_disable_userns()
        );
        assert!(BubblewrapVersion::parse("nonsense").is_none());
    }

    #[test]
    fn the_filesystem_is_an_allow_list_with_tmp_mounted_last() {
        let args = text(
            &backend(Some("bubblewrap 0.6.1"))
                .arguments(&spec("/cache/sb"))
                .unwrap(),
        );
        assert!(args.starts_with("--unshare-all --die-with-parent --new-session --cap-drop ALL"));
        assert!(args.contains("--clearenv --setenv PATH /usr/bin --setenv TMPDIR /tmp"));
        // No whole-filesystem bind, and the run folder itself is never bound.
        assert!(!args.contains("--ro-bind / /"));
        assert!(!args.contains("--bind /cache/sb/abc /cache/sb/abc "));
        assert!(!args.contains("--bind /cache/sb /"));
        let order = [
            "--ro-bind /usr /usr",
            "--ro-bind /etc /etc",
            "--dev /dev --proc /proc",
            "--bind /cache/sb/abc/workspace /cache/sb/abc/workspace",
            "--bind /cache/sb/abc/home /cache/sb/abc/home",
            "--bind /cache/sb/abc/tmp /tmp",
            "--chdir /cache/sb/abc/workspace",
        ];
        let mut at = 0;
        for part in order {
            let found = args[at..]
                .find(part)
                .unwrap_or_else(|| panic!("{part} in {args}"));
            at += found + part.len();
        }
        assert!(!args.contains("--share-net"));
        assert!(!args.contains("--disable-userns"));
    }

    #[test]
    fn the_network_is_shared_only_when_asked_and_new_bubblewrap_refuses_user_namespaces() {
        let mut shared = spec("/cache/sb");
        shared.network = true;
        let args = text(
            &backend(Some("bubblewrap 0.8.0"))
                .arguments(&shared)
                .unwrap(),
        );
        assert!(args.starts_with("--unshare-all --share-net --die-with-parent"));
        assert!(args.contains("--disable-userns"));
    }

    #[test]
    fn read_grants_are_read_only_and_after_the_run_folders() {
        let mut with = spec("/cache/sb");
        with.read_grants = vec![PathBuf::from("/opt/tool")];
        let args = text(&backend(None).arguments(&with).unwrap());
        let tmp = args.find("--bind /cache/sb/abc/tmp /tmp").unwrap();
        let grant = args.find("--ro-bind /opt/tool /opt/tool").unwrap();
        assert!(tmp < grant);
    }

    #[test]
    fn a_grant_that_holds_a_run_folder_is_refused() {
        let mut bad = spec("/cache/sb");
        bad.read_grants = vec![PathBuf::from("/cache/sb")];
        assert!(matches!(
            backend(None).arguments(&bad),
            Err(SandboxError::GrantRefused { .. })
        ));
        bad.read_grants = vec![PathBuf::from("/cache/sb/abc/workspace")];
        assert!(backend(None).arguments(&bad).is_err());
    }

    #[test]
    fn a_run_folder_under_tmp_or_a_relative_path_is_refused() {
        assert!(backend(None).arguments(&spec("/tmp/sb")).is_err());
        assert!(backend(None).arguments(&spec("relative/sb")).is_err());
        let mut outside = spec("/cache/sb");
        outside.cwd = PathBuf::from("/cache");
        assert!(backend(None).arguments(&outside).is_err());
    }

    #[test]
    fn the_command_is_the_wrapper_around_bubblewrap_and_never_the_program_itself() {
        let command = backend(Some("bubblewrap 0.6.1")).command(&spec("/cache/sb"));
        // The run folder does not exist, so the filter file cannot be written here.
        assert!(command.is_err());
        let command = backend(Some("bubblewrap 0.8.0"))
            .command(&spec("/cache/sb"))
            .unwrap();
        assert_eq!(command.get_program(), "/bin/sh");
        let args: Vec<_> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(&args[0..3], ["-c", WRAPPER, "sh"]);
        // No disk cap: no limit asked for beyond the default of zero blocks.
        assert_eq!(args[3], "0");
        assert_eq!(args[4], "-");
        assert_eq!(args[5], "/usr/bin/bwrap");
        assert!(args.ends_with(&["--".into(), "sh".into(), "-c".into(), "true".into()]));
        assert_eq!(command.get_envs().count(), 0);
    }

    #[test]
    fn missing_bubblewrap_is_unavailable_with_its_reason() {
        let none = Bubblewrap::discover_in(
            RunRoot::new(PathBuf::from("/var/empty")),
            Some(OsStr::new("/nonexistent-dir")),
        );
        assert_eq!(
            none.probe(),
            Probe::Unavailable(ProbeReason::BubblewrapMissing)
        );
        assert!(matches!(
            none.command(&spec("/cache/sb")),
            Err(SandboxError::Unavailable(ProbeReason::BubblewrapMissing))
        ));
    }

    #[test]
    fn failures_are_classified() {
        assert!(matches!(
            classify("bwrap: setting up uid map: Permission denied\n"),
            ProbeReason::UserNamespacesRefused(_)
        ));
        assert!(matches!(
            classify(
                "bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces.\n"
            ),
            ProbeReason::UserNamespacesRefused(_)
        ));
        assert!(matches!(
            classify("bwrap: Can't mount proc on /newroot/proc"),
            ProbeReason::Other(_)
        ));
    }

    #[test]
    fn blocks_round_up() {
        assert_eq!(blocks(0), 0);
        assert_eq!(blocks(1), 1);
        assert_eq!(blocks(1024), 2);
    }
}
