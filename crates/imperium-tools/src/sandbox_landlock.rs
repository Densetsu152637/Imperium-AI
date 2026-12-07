//! The Landlock backend of the OS tier (`isolation.os_backend = "landlock"`): the command's own
//! process restricts its file access (and, without a network, its TCP `connect` and `bind`)
//! before it runs its program, with no namespace and no mount. This is what the server image
//! uses, where bubblewrap does not run under Docker's default seccomp and AppArmor profiles.
//!
//! Landlock only allows, so the ruleset names what a command can reach and nothing else is:
//! the system folders (read and execute), a few named files of `HOME` (read only), the
//! session's folders and writable grants (read and write; read only in a read-only mount) and a
//! per-command temporary folder. The daemon's configuration, data, TLS key, `/run/secrets` and
//! socket folder are unreachable because nothing allows them. The price of an allow-list is that
//! it cannot hide a folder inside one it allows, so a session folder around a path the daemon
//! hides or guards is refused (see [`refusal_for`]) where bubblewrap would mask the path.
//!
//! Not mediated by Landlock: `connect` to a pathname Unix socket (the daemon's socket is
//! protected by its token, which lives in files the ruleset hides), UDP, and, before ABI 6, signals
//! and abstract sockets. The ruleset is described here, in the parent, as an
//! [`imperium_limits::confine::Confinement`], and built once to check that the kernel enforces
//! it. A command with no cap unit applies it in the child by `imperium_ipc::confine_before_exec`;
//! a command in a cap unit starts through the unit's launcher, which cannot carry that hook, so the
//! launcher applies the same confinement itself after joining the unit. Either way a kernel that
//! does not enforce it fails the command, which never runs unconfined.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use imperium_limits::confine::Access;
pub(crate) use imperium_limits::confine::Confinement;

use crate::ToolError;

/// Where a command's per-command temporary folders are made.
const TEMP_PARENT: &str = "/tmp";

/// The prefix of every per-command temporary folder, so stale ones can be told from other files.
const TEMP_PREFIX: &str = "imperium-cmd-";

/// Temporary folders older than this are removed the next time one is made: no command that
/// ought to be running still uses them.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const TEMP_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);

/// Folders a command may read and run programs from: the system's.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const SYSTEM_FOLDERS: [&str; 8] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/etc", "/opt",
];

/// The files of `HOME`, relative to it, a command may read (and nothing else in `HOME`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const HOME_FILES: [&str; 2] = [".gitconfig", ".ssh/known_hosts"];

/// What a command is allowed to reach.
#[derive(Debug, Clone)]
pub(crate) struct Plan<'a> {
    /// The command's working directory (one of the writable or readable folders).
    pub cwd: &'a Path,
    /// Folders the command may read and write.
    pub writable: &'a [PathBuf],
    /// Folders the command may only read (a read-only mount, read-only grants).
    pub readable: &'a [PathBuf],
    /// Paths the daemon hides from commands or guards (its folders, files and sockets): no
    /// allowed folder may contain one.
    pub hidden: &'a [PathBuf],
    /// The home folder, for its named files.
    pub home: Option<&'a Path>,
    /// Whether TCP `connect` and `bind` stay open.
    pub network: bool,
}

/// Why `plan` cannot be enforced by Landlock, if so: an allowed folder that contains a path the
/// daemon hides or guards would hand the command that path, and an allow-list cannot carve it
/// out again.
pub(crate) fn refusal_for(plan: &Plan<'_>) -> Option<String> {
    // Every folder or file the ruleset allows, the system's and the home files included: a
    // hidden path under `/etc` or `/opt` would be handed over with it.
    let fixed = SYSTEM_FOLDERS
        .iter()
        .map(PathBuf::from)
        .chain([PathBuf::from("/proc"), PathBuf::from("/dev")])
        .chain(
            plan.home
                .iter()
                .flat_map(|home| HOME_FILES.iter().map(|file| home.join(file))),
        );
    for allowed in plan
        .writable
        .iter()
        .chain(plan.readable)
        .cloned()
        .chain(fixed)
    {
        let around = plan.hidden.iter().find(|path| path.starts_with(&allowed));
        if let Some(path) = around {
            return Some(format!(
                "{} is open to commands and contains {}, which the daemon keeps from them, and \
                 the Landlock backend cannot hide a path inside a folder it allows; use a \
                 session folder that does not contain it, and keep the daemon's files out of \
                 the system folders",
                allowed.display(),
                path.display()
            ));
        }
    }
    for protected in plan.readable {
        if let Some(open) = plan
            .writable
            .iter()
            .find(|writable| protected.starts_with(writable))
        {
            return Some(format!(
                "the writable folder {} contains the read-only folder {}, and the Landlock \
                 backend cannot keep a folder inside it read-only",
                open.display(),
                protected.display()
            ));
        }
    }
    None
}

/// The error for a command that could not be started: the child could not apply its ruleset
/// (the fail-closed message), or the system's own reason.
pub(crate) fn spawn_error(error: &std::io::Error) -> ToolError {
    #[cfg(target_os = "linux")]
    if error.raw_os_error() == Some(imperium_ipc::LANDLOCK_NOT_ENFORCED) {
        return unavailable("Landlock did not enforce the ruleset on this kernel");
    }
    ToolError::Io(format!("could not start the command: {error}"))
}

/// The message of a command refused for want of Landlock: the two choices the user has.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn unavailable(what: &str) -> ToolError {
    ToolError::Io(format!(
        "{what}, so the command was not run: with isolation.os_backend = \"landlock\" a command \
         never runs unconfined. Use a host whose kernel has Landlock, or set \
         isolation.tier = \"policy\" knowingly (every secret is then open to agents' commands)"
    ))
}

#[cfg(target_os = "linux")]
fn no_landlock() -> ToolError {
    unavailable(
        "this kernel does not enforce Landlock (it needs Linux 5.13 or later with the module \
         enabled)",
    )
}

/// A temporary folder for one command, private to the user and under [`TEMP_PARENT`].
#[cfg(target_os = "linux")]
fn make_temp_folder() -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    sweep_stale_temp_folders();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let path = Path::new(TEMP_PARENT).join(format!(
        "{TEMP_PREFIX}{}-{}-{nanos}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::DirBuilder::new().mode(0o700).create(&path)?;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(path.join("cache"))?;
    Ok(path)
}

/// Removes this daemon's old per-command temporary folders (best effort, at most once a minute).
#[cfg(target_os = "linux")]
fn sweep_stale_temp_folders() {
    use std::sync::Mutex;
    use std::time::{Instant, SystemTime};
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let Ok(entries) = std::fs::read_dir(TEMP_PARENT) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(TEMP_PREFIX) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age > TEMP_MAX_AGE);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The process that runs `command` in `plan.cwd` under a Landlock ruleset built from `plan`
/// (the tests' entry; commands start through [`confined_command`]).
#[cfg(all(target_os = "linux", test))]
pub(crate) fn command(
    plan: &Plan<'_>,
    command: &str,
) -> Result<tokio::process::Command, ToolError> {
    confined_command(plan, command).map(|(process, _)| process)
}

/// [`command`], with the confinement its hook applies: a cap unit's launcher applies it instead,
/// since the unit's command is rebuilt behind the launcher without the hook.
#[cfg(target_os = "linux")]
pub(crate) fn confined_command(
    plan: &Plan<'_>,
    command: &str,
) -> Result<(tokio::process::Command, Confinement), ToolError> {
    command_with(plan, command, true)
}

/// [`confined_command`], where `kernel_has_landlock` false stands for a kernel that does not
/// enforce Landlock (tests only pass false): the command is refused, never run unconfined.
#[cfg(target_os = "linux")]
fn command_with(
    plan: &Plan<'_>,
    command: &str,
    kernel_has_landlock: bool,
) -> Result<(tokio::process::Command, Confinement), ToolError> {
    if !kernel_has_landlock {
        return Err(no_landlock());
    }
    if let Some(message) = refusal_for(plan) {
        return Err(ToolError::Io(message));
    }
    let temp = make_temp_folder().map_err(|error| {
        ToolError::Io(format!(
            "cannot make the command's temporary folder: {error}"
        ))
    })?;
    let confinement = confinement(plan, &temp);
    let ruleset = enforceable_ruleset(&confinement).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&temp);
    })?;
    let mut process = crate::exec::shell(command);
    process.current_dir(plan.cwd);
    process
        .env("TMPDIR", &temp)
        .env("TMP", &temp)
        .env("TEMP", &temp)
        .env("XDG_CACHE_HOME", temp.join("cache"));
    imperium_ipc::confine_before_exec(process.as_std_mut(), ruleset);
    Ok((process, confinement))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn confined_command(
    plan: &Plan<'_>,
    command_line: &str,
) -> Result<(tokio::process::Command, Confinement), ToolError> {
    command(plan, command_line).map(|process| (process, Confinement::default()))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn command(
    _plan: &Plan<'_>,
    _command: &str,
) -> Result<tokio::process::Command, ToolError> {
    Err(ToolError::Io(
        "isolation.os_backend = \"landlock\" needs Linux; use \"bwrap\" (the default, which is \
         Seatbelt on macOS) or another isolation tier"
            .into(),
    ))
}

/// What `plan` allows, with `temp` writable: the system folders (read and run), `/proc` (read),
/// `/dev` (devices), the named home files (read), the readable and writable folders.
#[cfg(target_os = "linux")]
fn confinement(plan: &Plan<'_>, temp: &Path) -> Confinement {
    let mut rules: Vec<(PathBuf, Access)> = SYSTEM_FOLDERS
        .iter()
        .map(|folder| (PathBuf::from(folder), Access::Read))
        .collect();
    rules.push((PathBuf::from("/proc"), Access::Read));
    rules.push((PathBuf::from("/dev"), Access::Device));
    if let Some(home) = plan.home {
        rules.extend(
            HOME_FILES
                .iter()
                .map(|file| (home.join(file), Access::ReadFile)),
        );
    }
    rules.extend(
        plan.readable
            .iter()
            .map(|folder| (folder.clone(), Access::Read)),
    );
    rules.extend(
        plan.writable
            .iter()
            .map(|folder| (folder.clone(), Access::ReadWrite)),
    );
    rules.push((temp.to_owned(), Access::ReadWrite));
    Confinement {
        rules,
        deny_tcp: !plan.network,
    }
}

/// The ruleset for `confinement`, after checking that this kernel can enforce it.
#[cfg(target_os = "linux")]
fn enforceable_ruleset(confinement: &Confinement) -> Result<landlock::RulesetCreated, ToolError> {
    use imperium_limits::confine::ConfineError;
    confinement.ruleset().map_err(|error| match error {
        ConfineError::NoLandlock => no_landlock(),
        // Without the ABI the command is refused rather than run with a network it was told
        // not to have.
        ConfineError::NoTcpRules => unavailable(
            "isolation.network = false needs Landlock ABI 4 (Linux 6.7 or later), which this \
             kernel does not have",
        ),
        ConfineError::Ruleset(message) => ToolError::Io(message),
    })
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    mod linux {
        use super::super::*;

        /// Whether a kernel without Landlock fails the tests (CI on Linux sets the variable to 1).
        fn landlock_required() -> bool {
            std::env::var("IMPERIUM_REQUIRE_LANDLOCK").is_ok_and(|value| value == "1")
        }

        /// Whether this machine's kernel can run the test: with `IMPERIUM_REQUIRE_LANDLOCK=1` (CI
        /// does), a kernel that cannot is a failure, not a skip.
        fn kernel_can(plan: &Plan<'_>) -> bool {
            match command(plan, "true") {
                Ok(_) => true,
                Err(error) => {
                    assert!(
                        !landlock_required(),
                        "Landlock is required here but unavailable: {error}"
                    );
                    eprintln!("skipped: {error}");
                    false
                }
            }
        }

        /// Stand-ins for the daemon's folders and a home folder, in one temporary folder.
        struct World {
            _dir: tempfile::TempDir,
            workspace: PathBuf,
            secrets: PathBuf,
            data: PathBuf,
            socket_folder: PathBuf,
            home: PathBuf,
        }

        fn world() -> World {
            let dir = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(dir.path()).unwrap();
            let put = |path: &str, text: &str| {
                let path = base.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, text).unwrap();
            };
            put("workspace/readme", "work");
            put("run_secrets/token", "secret");
            put("data/daemon.json", "token");
            put("socket/endpoint.json", "token");
            put("home/.gitconfig", "config");
            put("home/.ssh/known_hosts", "hosts");
            put("home/.ssh/id_ed25519", "key");
            put("home/.config/gh/hosts.yml", "login");
            put("home/.git-credentials", "credentials");
            World {
                workspace: base.join("workspace"),
                secrets: base.join("run_secrets"),
                data: base.join("data"),
                socket_folder: base.join("socket"),
                home: base.join("home"),
                _dir: dir,
            }
        }

        impl World {
            fn hidden(&self) -> Vec<PathBuf> {
                vec![
                    self.secrets.clone(),
                    self.data.clone(),
                    self.socket_folder.clone(),
                ]
            }

            /// Runs `script` confined and returns whether it succeeded, with its output; `None`
            /// where the kernel cannot run the test.
            async fn run(&self, network: bool, script: &str) -> Option<(bool, String)> {
                let writable = [self.workspace.clone()];
                let hidden = self.hidden();
                let plan = Plan {
                    cwd: &self.workspace,
                    writable: &writable,
                    readable: &[],
                    hidden: &hidden,
                    home: Some(&self.home),
                    network,
                };
                if !kernel_can(&plan) {
                    return None;
                }
                let output = command(&plan, script).unwrap().output().await.unwrap();
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                Some((output.status.success(), text))
            }
        }

        #[tokio::test]
        async fn a_command_writes_in_the_workspace_and_its_temporary_folder_only() {
            let world = world();
            let Some((ok, text)) = world
            .run(
                true,
                "echo hi > new.txt && cat new.txt && echo t > \"$TMPDIR/t\" && cat \"$TMPDIR/t\" \
                 && test -d \"$XDG_CACHE_HOME\"",
            )
            .await
        else {
            return;
        };
            assert!(ok, "{text}");
            assert!(world.workspace.join("new.txt").exists());
            let outside = world
                .run(true, "echo x > /usr/imperium-test-file")
                .await
                .unwrap();
            assert!(!outside.0, "{}", outside.1);
            let beside = world
                .run(true, &format!("echo x > {}/beside", world.data.display()))
                .await
                .unwrap();
            assert!(!beside.0, "{}", beside.1);
        }

        #[tokio::test]
        async fn the_daemons_folders_cannot_be_read() {
            let world = world();
            for path in [
                world.secrets.join("token"),
                world.data.join("daemon.json"),
                world.socket_folder.join("endpoint.json"),
            ] {
                let Some((ok, text)) = world.run(true, &format!("cat {}", path.display())).await
                else {
                    return;
                };
                assert!(
                    !ok && text.contains("Permission denied"),
                    "{path:?}: {text}"
                );
            }
            let listed = world
                .run(true, &format!("ls {}", world.data.display()))
                .await
                .unwrap();
            assert!(!listed.0, "{}", listed.1);
        }

        #[tokio::test]
        async fn only_two_named_files_of_home_can_be_read_and_none_written() {
            let world = world();
            let home = world.home.display();
            let Some((ok, text)) = world
                .run(
                    true,
                    &format!("cat {home}/.gitconfig {home}/.ssh/known_hosts"),
                )
                .await
            else {
                return;
            };
            assert!(
                ok && text.contains("config") && text.contains("hosts"),
                "{text}"
            );
            for secret in [
                ".ssh/id_ed25519",
                ".config/gh/hosts.yml",
                ".git-credentials",
            ] {
                let (ok, text) = world
                    .run(true, &format!("cat {home}/{secret}"))
                    .await
                    .unwrap();
                assert!(
                    !ok && text.contains("Permission denied"),
                    "{secret}: {text}"
                );
            }
            for write in [
                format!("echo x > {home}/planted"),
                format!("echo x > {home}/.gitconfig"),
                format!("echo x >> {home}/.ssh/known_hosts"),
                format!("rm {home}/.gitconfig"),
            ] {
                let (ok, text) = world.run(true, &write).await.unwrap();
                assert!(!ok, "{write}: {text}");
            }
            assert_eq!(
                std::fs::read_to_string(world.home.join(".gitconfig")).unwrap(),
                "config"
            );
            assert!(!world.home.join("planted").exists());
        }

        #[tokio::test]
        async fn the_daemons_process_memory_and_environment_cannot_be_read() {
            let world = world();
            let environ = format!("/proc/{}/environ", std::process::id());
            // The same user can read it from outside the sandbox: the denial is Landlock's.
            assert!(std::fs::read(&environ).is_ok());
            let Some((ok, text)) = world.run(true, &format!("cat {environ}")).await else {
                return;
            };
            assert!(!ok, "{text}");
            let (ok, text) = world
                .run(
                    true,
                    &format!("head -c 1 /proc/{}/maps", std::process::id()),
                )
                .await
                .unwrap();
            assert!(!ok, "{text}");
        }

        #[tokio::test]
        async fn a_session_folder_around_a_hidden_path_refuses_the_command() {
            let world = world();
            let writable = [world.workspace.parent().unwrap().to_path_buf()];
            let hidden = world.hidden();
            let plan = Plan {
                cwd: &writable[0],
                writable: &writable,
                readable: &[],
                hidden: &hidden,
                home: None,
                network: true,
            };
            let error = command(&plan, "true").unwrap_err().to_string();
            assert!(error.contains("cannot hide a path"), "{error}");
            // A read-only folder inside a writable one cannot stay read-only either.
            let readable = [world.workspace.clone()];
            let plan = Plan {
                cwd: &writable[0],
                writable: &writable,
                readable: &readable,
                hidden: &[],
                home: None,
                network: true,
            };
            let error = refusal_for(&plan).unwrap();
            assert!(error.contains("read-only folder"), "{error}");
        }

        #[tokio::test]
        async fn a_hidden_path_under_a_system_folder_refuses_the_command() {
            let world = world();
            let writable = [world.workspace.clone()];
            for hidden in [
                PathBuf::from("/etc/imperium-passphrase"),
                PathBuf::from("/opt/imperium/data"),
                PathBuf::from("/usr/lib/imperium"),
                world.home.join(".ssh/known_hosts"),
            ] {
                let hidden = [hidden];
                let plan = Plan {
                    cwd: &world.workspace,
                    writable: &writable,
                    readable: &[],
                    hidden: &hidden,
                    home: Some(&world.home),
                    network: true,
                };
                let error = command(&plan, "touch ran").unwrap_err().to_string();
                assert!(error.contains("cannot hide a path"), "{hidden:?}: {error}");
            }
            assert!(!world.workspace.join("ran").exists());
        }

        #[tokio::test]
        async fn a_read_only_session_cannot_write_its_folders() {
            let world = world();
            let readable = [world.workspace.clone()];
            let hidden = world.hidden();
            let plan = Plan {
                cwd: &world.workspace,
                writable: &[],
                readable: &readable,
                hidden: &hidden,
                home: None,
                network: true,
            };
            if !kernel_can(&plan) {
                return;
            }
            let read = command(&plan, "cat readme")
                .unwrap()
                .output()
                .await
                .unwrap();
            assert!(read.status.success());
            let write = command(&plan, "echo x > readme")
                .unwrap()
                .output()
                .await
                .unwrap();
            assert!(!write.status.success());
        }

        #[tokio::test]
        async fn without_landlock_the_command_is_refused_with_the_two_choices() {
            let world = world();
            let writable = [world.workspace.clone()];
            let plan = Plan {
                cwd: &world.workspace,
                writable: &writable,
                readable: &[],
                hidden: &[],
                home: None,
                network: true,
            };
            let error = command_with(&plan, "touch ran", false)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("a host whose kernel has Landlock"),
                "{error}"
            );
            assert!(error.contains("isolation.tier = \"policy\""), "{error}");
            assert!(!world.workspace.join("ran").exists());
        }

        #[tokio::test]
        async fn tcp_connect_is_denied_without_a_network_where_the_kernel_can() {
            let world = world();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let connect = format!("bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}'");
            let Some((ok, text)) = world.run(true, &connect).await else {
                return;
            };
            assert!(ok, "the control connect should work: {text}");
            let writable = [world.workspace.clone()];
            let plan = Plan {
                cwd: &world.workspace,
                writable: &writable,
                readable: &[],
                hidden: &[],
                home: None,
                network: false,
            };
            match command(&plan, &connect) {
                Ok(mut process) => {
                    let output = process.output().await.unwrap();
                    assert!(!output.status.success(), "the connect went through");
                }
                Err(error) => {
                    assert!(!landlock_required(), "{error}");
                    eprintln!("skipped (needs Landlock ABI 4): {error}");
                    assert!(error.to_string().contains("ABI 4"));
                }
            }
        }
    }
}
