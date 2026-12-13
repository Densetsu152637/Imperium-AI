//! The machine-wide llama.cpp install: one copy of each build under the machine-wide folder
//! ([`imperium_config::Paths::machine_dir`], such as `C:\Program Files\Imperium`), laid out as
//! in the user's data folder (`runtimes/llama.cpp/<build>/imperium-runtime-llama.cpp-<pack>/`,
//! with `active.json` naming the build in use), so every user of the machine and other tools that
//! take a `llama-server` path can run the same binaries.
//!
//! Only administrators write there. An install ([`install_for_machine`]) downloads, verifies
//! and smoke-tests the build as the user, in a staging folder under the user's data folder, then
//! copies it into place with [`promote`]: directly when this process may write there, otherwise
//! through one elevated run of the daemon's own executable (`imperium-core runtime-promote`, a
//! UAC prompt on Windows, `pkexec` on Linux). The elevated run takes the path of a request file
//! and that file's SHA-256 on its command line, never a destination: it writes only under the
//! machine-wide folder it works out itself, copies only the files the request lists, hashes each
//! copy inside the administrators-only folder against the digest the user's process computed
//! after verifying the build, and only then renames the finished build into place and switches
//! `active.json` (written to a temporary file and renamed, so readers see the old or the new
//! build, never a half-written one). A build folder under the machine-wide releases therefore
//! exists only once every file in it was checked. When the prompt is declined, the user has no
//! administrator rights, or the OS has no elevated install (macOS for now), the build stays the
//! user's own, in the data folder, and the install says so.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use imperium_api::encoding::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::runtime::{
    InstallError, Installed, Progress, Release, Roots, Verify, activate, install_first_working,
    pack_dir_in, read_active, server_in, valid_ref,
};

/// The argument that makes the daemon's executable run [`run_helper`] instead of the daemon.
pub const HELPER_ARG: &str = "runtime-promote";
/// The folder under `<data>/runtimes` a build is staged in before it is copied machine-wide.
const STAGING: &str = "machine-staging";
/// The request file the elevated run reads, under `<data>/runtimes`.
const REQUEST_FILE: &str = "machine-install-request.json";
/// The largest request file read: a build has a few hundred files.
const MAX_REQUEST_BYTES: u64 = 4 * 1024 * 1024;

/// One file of a verified build, by its path relative to the build folder (`/`-separated).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDigest {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

/// What the elevated run copies: the verified build in `source` (the user's staging folder), as
/// `pack` of `release`, file by file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub source: PathBuf,
    pub release: String,
    pub pack: String,
    pub files: Vec<FileDigest>,
}

/// Why a copy into the machine-wide folder failed. Each kind is also the elevated run's exit
/// code ([`PromoteError::exit_code`]), the only thing it reports: it writes nothing into the
/// user's folders.
#[derive(Debug, thiserror::Error)]
pub enum PromoteError {
    #[error("the install request is not valid: {0}")]
    Request(String),
    #[error("{0} does not match the build that was verified")]
    Mismatch(String),
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
}

impl PromoteError {
    /// Whether an elevated run may succeed where this process failed: it could not write the
    /// machine-wide folder (access denied, typically). A refused request or a changed file
    /// fails the same way elevated.
    pub fn needs_elevation(&self) -> bool {
        matches!(self, PromoteError::Io(..))
    }

    /// The elevated run's exit code for this error.
    pub fn exit_code(&self) -> i32 {
        match self {
            PromoteError::Request(_) => 3,
            PromoteError::Mismatch(_) => 4,
            PromoteError::Io(..) => 5,
        }
    }

    /// What an exit code of the elevated run means.
    pub fn describe_exit(code: i64) -> String {
        match code {
            3 => "the elevated install refused the request".into(),
            4 => {
                "a file changed after it was verified, so nothing was installed machine-wide".into()
            }
            5 => "the elevated install could not write the machine-wide folder".into(),
            code => format!("the elevated install failed (exit code {code})"),
        }
    }
}

fn io(context: impl Into<String>) -> impl FnOnce(std::io::Error) -> PromoteError {
    let context = context.into();
    move |error| PromoteError::Io(context, error)
}

/// Whether `pack` can name a build (`windows-x64-cuda13`): lowercase letters, digits and inner
/// dashes, so nothing else is ever joined onto a path.
pub fn valid_pack(pack: &str) -> bool {
    !pack.is_empty()
        && pack.len() <= 64
        && !pack.starts_with('-')
        && !pack.ends_with('-')
        && pack
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Whether `path` is a plain relative path inside a build: `/`-separated names, none empty,
/// `.` or `..`, and none a Windows drive, device or stream name.
fn valid_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && path.split('/').all(|name| {
            !name.is_empty()
                && name != "."
                && name != ".."
                && !name.contains(['\\', ':', '\0'])
                && Path::new(name)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
        })
}

/// Every file under `dir` with its SHA-256 and size, sorted by path. A link (or anything that is
/// neither a file nor a folder) is refused: a build is plain files.
pub fn tree_digests(dir: &Path) -> std::io::Result<Vec<FileDigest>> {
    let mut files = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), String::new())];
    while let Some((folder, prefix)) = pending.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let name = entry.file_name().into_string().map_err(|name| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{} is not a valid name", name.to_string_lossy()),
                )
            })?;
            let relative = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push((entry.path(), format!("{relative}/")));
            } else if kind.is_file() {
                let (sha256, size) = digest(&mut std::fs::File::open(entry.path())?, None)?;
                files.push(FileDigest {
                    path: relative,
                    sha256,
                    size,
                });
            } else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{relative} is not a plain file"),
                ));
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// The SHA-256 and size of what `from` holds, also written to `to` when given.
fn digest(
    from: &mut impl Read,
    mut to: Option<&mut std::fs::File>,
) -> std::io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    let mut size = 0u64;
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        if let Some(out) = to.as_deref_mut() {
            out.write_all(&buffer[..read])?;
        }
        size += read as u64;
    }
    Ok((hex(&hasher.finalize()), size))
}

/// Checks that the build in `dir` holds exactly `files`, each with its digest.
pub fn verify_tree(dir: &Path, files: &[FileDigest]) -> Result<(), PromoteError> {
    let found = tree_digests(dir).map_err(io(dir.display().to_string()))?;
    if found == files {
        Ok(())
    } else {
        Err(PromoteError::Mismatch(dir.display().to_string()))
    }
}

fn check_request(request: &Request) -> Result<(), PromoteError> {
    if !valid_ref(&request.release) {
        return Err(PromoteError::Request(format!(
            "{} is not a llama.cpp release",
            request.release
        )));
    }
    if !valid_pack(&request.pack) {
        return Err(PromoteError::Request(format!(
            "{} is not a build name",
            request.pack
        )));
    }
    if !request.source.is_absolute() {
        return Err(PromoteError::Request(
            "the staged build is not an absolute path".into(),
        ));
    }
    if let Some(bad) = request.files.iter().find(|file| {
        !valid_relative(&file.path)
            || file.sha256.len() != 64
            || !file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
    }) {
        return Err(PromoteError::Request(format!(
            "{} is not a file of a build",
            bad.path
        )));
    }
    let server = server_in(Path::new(""));
    let server = server.to_string_lossy().replace('\\', "/");
    if !request.files.iter().any(|file| file.path == server) {
        return Err(PromoteError::Request(format!("the build has no {server}")));
    }
    Ok(())
}

/// Copies the verified build `request` names into `machine_dir` and switches the machine-wide
/// install to it; returns its `llama-server`. Only the listed files are copied, each hashed as it
/// is written into an administrators-only staging folder beside the releases and compared with
/// its digest, and the build is renamed into place only when every file matched; a build of the
/// same release already there is kept when it is identical, else replaced. On any failure the
/// staging folder is removed and the build in use (and `active.json`) is left as it was.
pub fn promote(request: &Request, machine_dir: &Path) -> Result<PathBuf, PromoteError> {
    check_request(request)?;
    let target = pack_dir_in(machine_dir, &request.release, &request.pack);
    let release_dir = target
        .parent()
        .expect("a build folder is inside its release folder")
        .to_path_buf();
    let releases = release_dir
        .parent()
        .expect("a release folder is inside the releases folder")
        .to_path_buf();
    create_dirs(&releases)?;
    let staging = releases.join(format!(".staging-{}-{}", request.release, request.pack));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir(&staging).map_err(io(staging.display().to_string()))?;
    let copied = copy_listed(request, &staging);
    let placed = copied.and_then(|()| {
        if target.is_dir() {
            if verify_tree(&target, &request.files).is_ok() {
                return Ok(());
            }
            std::fs::remove_dir_all(&target).map_err(io(target.display().to_string()))?;
        }
        create_dirs(&release_dir)?;
        std::fs::rename(&staging, &target).map_err(io(target.display().to_string()))
    });
    let _ = std::fs::remove_dir_all(&staging);
    placed?;
    activate(machine_dir, &request.release).map_err(io(format!(
        "switching the machine-wide llama.cpp to {}",
        request.release
    )))?;
    Ok(server_in(&target))
}

/// Creates `dir` and its parents; on Unix readable and searchable by everyone, writable by the
/// owner (the administrator) only. On Windows they inherit Program Files' permissions.
fn create_dirs(dir: &Path) -> Result<(), PromoteError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(dir)
            .map_err(io(dir.display().to_string()))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(io(dir.display().to_string()))
    }
}

fn copy_listed(request: &Request, staging: &Path) -> Result<(), PromoteError> {
    for file in &request.files {
        let from = file
            .path
            .split('/')
            .fold(request.source.clone(), |path, name| path.join(name));
        let to = file
            .path
            .split('/')
            .fold(staging.to_path_buf(), |path, name| path.join(name));
        let shown = || file.path.clone();
        // A link in the staged build is refused rather than followed: an elevated copy must not
        // read a file the user could not.
        let kind = std::fs::symlink_metadata(&from).map_err(io(shown()))?;
        if !kind.file_type().is_file() {
            return Err(PromoteError::Mismatch(shown()));
        }
        if let Some(parent) = to.parent() {
            create_dirs(parent)?;
        }
        let mut source = std::fs::File::open(&from).map_err(io(shown()))?;
        let mut out = std::fs::File::create(&to).map_err(io(shown()))?;
        let (sha256, size) = digest(&mut source, Some(&mut out)).map_err(io(shown()))?;
        if sha256 != file.sha256 || size != file.size {
            return Err(PromoteError::Mismatch(shown()));
        }
        set_mode(&to, &kind).map_err(io(shown()))?;
    }
    Ok(())
}

#[cfg(unix)]
fn set_mode(file: &Path, source: &std::fs::Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let executable = source.permissions().mode() & 0o111 != 0;
    let mode = if executable { 0o755 } else { 0o644 };
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: &std::fs::Metadata) -> std::io::Result<()> {
    Ok(())
}

/// The elevated run (`imperium-core runtime-promote --request <file> --sha256 <hex>`): reads the
/// request, checks it against the digest it was given, and [`promote`]s it into this machine's
/// machine-wide folder ([`imperium_config::system_machine_dir`]; never a folder from the
/// command line). Returns the exit code: 0 when the build is in place, else
/// [`PromoteError::exit_code`].
pub fn run_helper(args: Vec<OsString>) -> i32 {
    match helper(args) {
        Ok(server) => {
            println!("{}", server.display());
            0
        }
        Err(error) => {
            eprintln!("imperium-core {HELPER_ARG}: {error}");
            error.exit_code()
        }
    }
}

fn helper(args: Vec<OsString>) -> Result<PathBuf, PromoteError> {
    let (request_file, expected) = helper_args(args)?;
    let machine_dir = imperium_config::system_machine_dir()
        .ok_or_else(|| PromoteError::Request("this machine has no machine-wide folder".into()))?;
    let request = read_request(&request_file, &expected)?;
    promote(&request, &machine_dir)
}

/// `--request <file> --sha256 <hex>`, in that order and nothing else.
fn helper_args(args: Vec<OsString>) -> Result<(PathBuf, String), PromoteError> {
    let usage = || {
        PromoteError::Request(format!(
            "usage: {HELPER_ARG} --request <file> --sha256 <hex>"
        ))
    };
    let [flag_request, request, flag_sha, sha]: [OsString; 4] =
        args.try_into().map_err(|_| usage())?;
    if flag_request != "--request" || flag_sha != "--sha256" {
        return Err(usage());
    }
    let sha = sha.into_string().map_err(|_| usage())?;
    if sha.len() != 64 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(usage());
    }
    Ok((PathBuf::from(request), sha.to_ascii_lowercase()))
}

/// The request in `file`, refused unless its bytes hash to `expected`.
pub fn read_request(file: &Path, expected: &str) -> Result<Request, PromoteError> {
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .map_err(io(file.display().to_string()))?
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io(file.display().to_string()))?;
    if bytes.len() as u64 > MAX_REQUEST_BYTES {
        return Err(PromoteError::Request("the request is too large".into()));
    }
    if hex(&Sha256::digest(&bytes)) != expected {
        return Err(PromoteError::Mismatch("the install request".into()));
    }
    serde_json::from_slice(&bytes).map_err(|error| PromoteError::Request(error.to_string()))
}

/// Runs the elevated copy: given the request file and its SHA-256, `Ok` once the elevated run
/// exited successfully, else why it did not (declined, no administrator, not supported here).
pub type Elevate = fn(&Path, &str) -> Result<(), String>;

/// [`Elevate`] through the daemon's own executable: a UAC prompt on Windows, `pkexec` on Linux.
/// macOS has no elevated install yet.
pub fn elevate_with_helper(request: &Path, sha256: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let args: [&std::ffi::OsStr; 5] = [
        HELPER_ARG.as_ref(),
        "--request".as_ref(),
        request.as_os_str(),
        "--sha256".as_ref(),
        sha256.as_ref(),
    ];
    elevated(&exe, &args)
}

#[cfg(windows)]
fn elevated(exe: &Path, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    match imperium_ipc::run_elevated(exe, args) {
        Ok(imperium_ipc::Elevated::Exited(0)) => Ok(()),
        Ok(imperium_ipc::Elevated::Exited(code)) => Err(PromoteError::describe_exit(code.into())),
        Ok(imperium_ipc::Elevated::Declined) => Err("the administrator prompt was declined".into()),
        Err(error) => Err(format!(
            "the administrator prompt could not be shown: {error}"
        )),
    }
}

#[cfg(target_os = "linux")]
fn elevated(exe: &Path, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let pkexec = Path::new("/usr/bin/pkexec");
    if !pkexec.is_file() {
        return Err("pkexec is not installed, so nothing can be installed machine-wide".into());
    }
    let status = std::process::Command::new(pkexec)
        .arg(exe)
        .args(args)
        .stdin(std::process::Stdio::null())
        .status()
        .map_err(|error| format!("pkexec could not run: {error}"))?;
    match status.code() {
        Some(0) => Ok(()),
        // pkexec's own codes: not authorised or dismissed (126), no authentication agent (127).
        Some(126) => Err("the administrator prompt was declined".into()),
        Some(127) => Err("no administrator prompt could be shown (no polkit agent)".into()),
        Some(code) => Err(PromoteError::describe_exit(code.into())),
        None => Err("the elevated install was stopped".into()),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn elevated(_: &Path, _: &[&std::ffi::OsStr]) -> Result<(), String> {
    Err("this OS has no elevated install yet".into())
}

/// Where an install ended up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    /// The build, with the `llama-server` it is used from.
    pub installed: Installed,
    /// Whether it is the machine-wide install.
    pub shared: bool,
    /// Where it went and, for the user's own folder, why: for the install's message.
    pub note: String,
}

/// Installs the first of `packs` from `release` that works here ([`install_first_working`],
/// checked with `verify`) and switches to it: machine-wide when `roots` has a machine-wide
/// folder and this process may write it or `elevate` succeeds, otherwise in the user's data
/// folder. The build is downloaded, verified and smoke-tested as the user in
/// `<data>/runtimes/machine-staging` first. Nothing the user had installed before is removed.
pub async fn install_for_machine(
    http: &reqwest::Client,
    release: &Release,
    roots: &Roots,
    packs: &[String],
    verify: Verify<'_>,
    progress: Progress<'_>,
    elevate: Elevate,
) -> Result<Placed, InstallError> {
    let Some(machine_dir) = roots.shared.clone() else {
        let installed =
            install_first_working(http, release, &roots.user, packs, verify, progress).await?;
        switch_user(&roots.user, &installed)?;
        return Ok(Placed {
            installed,
            shared: false,
            note: "installed for this user only: a self-contained IMPERIUM_HOME has no \
                   machine-wide folder"
                .into(),
        });
    };
    let runtimes = roots.user.join("runtimes");
    let staging = runtimes.join(STAGING);
    let _ = std::fs::remove_dir_all(&staging);
    let installed = install_first_working(http, release, &staging, packs, verify, progress).await;
    let mut installed = match installed {
        Ok(installed) => installed,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(error);
        }
    };
    let build = pack_dir_in(&staging, &installed.release, &installed.pack);
    let (release_tag, pack) = (installed.release.clone(), installed.pack.clone());
    let to_machine = {
        let (build, machine_dir) = (build.clone(), machine_dir.clone());
        tokio::task::spawn_blocking(move || {
            promote_or_elevate(
                &build,
                &release_tag,
                &pack,
                &machine_dir,
                &runtimes,
                elevate,
            )
        })
        .await
        .unwrap_or_else(|error| Err(error.to_string()))
    };
    let placed = match to_machine {
        Ok(server) => {
            installed.server = server;
            Ok(Placed {
                installed,
                shared: true,
                note: format!(
                    "installed machine-wide in {}, for every user and for other tools that take \
                     a llama-server path",
                    crate::runtime::releases_root(&machine_dir).display()
                ),
            })
        }
        Err(why) => {
            tracing::info!(%why, "llama.cpp not installed machine-wide; keeping it for this user");
            keep_for_user(&build, &roots.user, &installed).map(|server| {
                installed.server = server;
                Placed {
                    installed,
                    shared: false,
                    note: format!(
                        "installed for this user only, not machine-wide ({why}); install again \
                         as an administrator to share it with other users and tools"
                    ),
                }
            })
        }
    };
    let _ = std::fs::remove_dir_all(&staging);
    placed
}

fn switch_user(data_dir: &Path, installed: &Installed) -> Result<(), InstallError> {
    activate(data_dir, &installed.release).map_err(|error| {
        InstallError::Io(
            format!(
                "{} is installed but could not be switched to",
                installed.release
            ),
            error,
        )
    })
}

/// Moves the staged `build` into the user's data folder and switches to it there.
fn keep_for_user(
    build: &Path,
    data_dir: &Path,
    installed: &Installed,
) -> Result<PathBuf, InstallError> {
    let target = pack_dir_in(data_dir, &installed.release, &installed.pack);
    let _ = std::fs::remove_dir_all(&target);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| InstallError::Io(parent.display().to_string(), error))?;
    }
    std::fs::rename(build, &target)
        .map_err(|error| InstallError::Io(target.display().to_string(), error))?;
    switch_user(data_dir, installed)?;
    Ok(server_in(&target))
}

/// Copies the verified `build` machine-wide: in this process when it may write there, else
/// through `elevate` with a request file under `runtimes` (the user's). Afterwards the build in
/// place is checked against the digests again, as this user can read it, and must be the one
/// `active.json` names.
fn promote_or_elevate(
    build: &Path,
    release: &str,
    pack: &str,
    machine_dir: &Path,
    runtimes: &Path,
    elevate: Elevate,
) -> Result<PathBuf, String> {
    let files = tree_digests(build).map_err(|error| error.to_string())?;
    let request = Request {
        source: build.to_path_buf(),
        release: release.to_string(),
        pack: pack.to_string(),
        files,
    };
    match promote(&request, machine_dir) {
        Ok(server) => return Ok(server),
        Err(error) if error.needs_elevation() => {}
        Err(error) => return Err(error.to_string()),
    }
    let bytes = serde_json::to_vec(&request).map_err(|error| error.to_string())?;
    let file = runtimes.join(REQUEST_FILE);
    std::fs::write(&file, &bytes).map_err(|error| format!("{}: {error}", file.display()))?;
    let elevated = elevate(&file, &hex(&Sha256::digest(&bytes)));
    let _ = std::fs::remove_file(&file);
    elevated?;
    let target = pack_dir_in(machine_dir, release, pack);
    verify_tree(&target, &request.files).map_err(|error| error.to_string())?;
    if read_active(machine_dir).is_none_or(|active| active.release != release) {
        return Err("the machine-wide install was not switched to the new build".into());
    }
    Ok(server_in(&target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{archive_name, releases_root};

    const RELEASE: &str = "b12180";
    const PACK: &str = "windows-x64-cpu";

    /// A verified-looking build in `dir`: `llama-server` and a library beside it.
    fn build(dir: &Path, marker: &str) -> PathBuf {
        let build = dir.join(archive_name(PACK));
        let server = server_in(&build);
        std::fs::create_dir_all(server.parent().unwrap()).unwrap();
        std::fs::write(&server, format!("server {marker}")).unwrap();
        std::fs::write(server.with_file_name("ggml.dll"), marker).unwrap();
        std::fs::write(build.join("imperium-runtime.json"), "{}").unwrap();
        build
    }

    fn request(build: &Path, release: &str) -> Request {
        Request {
            source: build.to_path_buf(),
            release: release.into(),
            pack: PACK.into(),
            files: tree_digests(build).unwrap(),
        }
    }

    #[test]
    fn a_verified_build_is_copied_and_switched_to() {
        let staged = tempfile::tempdir().unwrap();
        let machine = tempfile::tempdir().unwrap();
        let source = build(staged.path(), "one");
        let server = promote(&request(&source, RELEASE), machine.path()).unwrap();
        assert_eq!(
            server,
            server_in(&pack_dir_in(machine.path(), RELEASE, PACK))
        );
        assert_eq!(std::fs::read_to_string(&server).unwrap(), "server one");
        assert_eq!(read_active(machine.path()).unwrap().release, RELEASE);
        // No staging folder is left beside the releases.
        let left: Vec<_> = std::fs::read_dir(releases_root(machine.path()))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .filter(|name| name.to_string_lossy().starts_with('.'))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        // The staged source is the user's; it is not touched.
        assert!(server_in(&source).is_file());
    }

    #[test]
    fn an_update_switches_atomically_and_keeps_the_build_before_it() {
        let staged = tempfile::tempdir().unwrap();
        let machine = tempfile::tempdir().unwrap();
        let old = build(&staged.path().join("old"), "old");
        promote(&request(&old, "b100"), machine.path()).unwrap();
        let new = build(&staged.path().join("new"), "new");
        let server = promote(&request(&new, "b200"), machine.path()).unwrap();
        let active = read_active(machine.path()).unwrap();
        assert_eq!(
            (active.release.as_str(), active.previous.as_deref()),
            ("b200", Some("b100"))
        );
        assert_eq!(std::fs::read_to_string(server).unwrap(), "server new");
        // The build in use before stays where a running server (or another tool) has it.
        assert!(server_in(&pack_dir_in(machine.path(), "b100", PACK)).is_file());
        assert!(
            !releases_root(machine.path())
                .join("active.json.tmp")
                .exists()
        );
    }

    #[test]
    fn a_file_changed_after_verification_leaves_the_install_in_use_alone() {
        let staged = tempfile::tempdir().unwrap();
        let machine = tempfile::tempdir().unwrap();
        let good = build(&staged.path().join("good"), "good");
        promote(&request(&good, "b100"), machine.path()).unwrap();
        let next = build(&staged.path().join("next"), "next");
        let verified = request(&next, "b200");
        // Swapped between the user's verification and the elevated copy.
        std::fs::write(server_in(&next), "something else").unwrap();
        let error = promote(&verified, machine.path()).unwrap_err();
        assert!(matches!(error, PromoteError::Mismatch(_)), "{error}");
        assert_eq!(error.exit_code(), 4);
        assert_eq!(read_active(machine.path()).unwrap().release, "b100");
        assert!(
            !releases_root(machine.path())
                .join("b200")
                .join(archive_name(PACK))
                .exists()
        );
        assert_eq!(
            std::fs::read_to_string(server_in(&pack_dir_in(machine.path(), "b100", PACK))).unwrap(),
            "server good"
        );
    }

    #[test]
    fn requests_naming_anything_but_a_build_are_refused() {
        let staged = tempfile::tempdir().unwrap();
        let machine = tempfile::tempdir().unwrap();
        let source = build(staged.path(), "x");
        let base = request(&source, RELEASE);
        let mut bad = Vec::new();
        for release in ["../b1", "b1/../../x", "latest"] {
            bad.push(Request {
                release: release.into(),
                ..base.clone()
            });
        }
        for pack in ["../cpu", "Windows", "a/b"] {
            bad.push(Request {
                pack: pack.into(),
                ..base.clone()
            });
        }
        for path in [
            "../escape",
            "bin/../../x",
            "/etc/passwd",
            "C:/x",
            "bin//x",
            "bin\\x",
        ] {
            let mut files = base.files.clone();
            files[0].path = path.into();
            bad.push(Request {
                files,
                ..base.clone()
            });
        }
        let mut files = base.files.clone();
        files.retain(|file| !file.path.starts_with("bin/llama-server"));
        bad.push(Request {
            files,
            ..base.clone()
        });
        for request in bad {
            let error = promote(&request, machine.path()).unwrap_err();
            assert!(
                matches!(error, PromoteError::Request(_)),
                "{request:?}: {error}"
            );
        }
        assert!(!releases_root(machine.path()).exists());
    }

    #[test]
    fn the_request_file_must_match_its_digest() {
        let staged = tempfile::tempdir().unwrap();
        let source = build(staged.path(), "x");
        let bytes = serde_json::to_vec(&request(&source, RELEASE)).unwrap();
        let file = staged.path().join("request.json");
        std::fs::write(&file, &bytes).unwrap();
        let sha = hex(&Sha256::digest(&bytes));
        assert_eq!(read_request(&file, &sha).unwrap().release, RELEASE);
        assert!(matches!(
            read_request(&file, &"0".repeat(64)),
            Err(PromoteError::Mismatch(_))
        ));
        assert!(helper_args(vec!["--request".into(), file.clone().into()]).is_err());
        assert!(
            helper_args(vec![
                "--request".into(),
                file.into(),
                "--sha256".into(),
                "not-hex".into()
            ])
            .is_err()
        );
    }

    #[test]
    fn a_staged_link_is_not_followed() {
        let staged = tempfile::tempdir().unwrap();
        let machine = tempfile::tempdir().unwrap();
        let source = build(staged.path(), "x");
        let verified = request(&source, RELEASE);
        let library = server_in(&source).with_file_name("ggml.dll");
        std::fs::remove_file(&library).unwrap();
        let secret = staged.path().join("secret");
        std::fs::write(&secret, "x").unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&secret, &library);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&secret, &library);
        if linked.is_err() {
            // Creating links needs Developer Mode or an administrator on Windows.
            return;
        }
        let error = promote(&verified, machine.path()).unwrap_err();
        assert!(matches!(error, PromoteError::Mismatch(_)), "{error}");
        assert!(read_active(machine.path()).is_none());
    }
}
