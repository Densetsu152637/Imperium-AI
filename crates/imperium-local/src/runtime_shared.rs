//! The machine-wide llama.cpp install: one copy of each build under the machine-wide folder
//! ([`imperium_config::Paths::machine_dir`], such as `C:\Program Files\Imperium`), laid out as
//! in the user's data folder (`runtimes/llama.cpp/<build>/imperium-runtime-llama.cpp-<pack>/`,
//! with `active.json` naming the build in use), so every user of the machine and other tools that
//! take a `llama-server` path can run the same binaries.
//!
//! Only administrators write there. An install ([`install_for_machine`]) downloads, verifies
//! and smoke-tests the build as the user, in a staging folder under the user's data folder,
//! keeping the verified release archives, then puts it machine-wide with [`promote`]: directly
//! when this process may write there, otherwise through one elevated run of the daemon's own
//! executable (`imperium-core runtime-promote`, a UAC prompt on Windows, `pkexec` on Linux), and
//! only when that executable is itself in an administrators-only folder ([`program_admin_only`]).
//!
//! The elevated run trusts nothing the user's process made. Its command line names only the
//! release, the build, the machine-wide folder (which must be the one it works out itself) and
//! the folder holding the downloaded archives. It reads the release's asset digests from GitHub
//! itself, over TLS ([`helper_client`]: no proxy, only the certificate authorities built into
//! the program, only GitHub's API host, so no setting the user can change decides what it
//! trusts), refuses a release older than the machine-wide build in use unless its command line
//! says `--rollback`, copies each archive into an administrators-only staging folder while
//! hashing it, refuses any whose digest differs from the release's, and unpacks the build there
//! from those copies itself. The finished build is renamed into place (a build of the same
//! release already there is moved aside first and restored on failure), then `active.json` is
//! switched (written to a temporary file and renamed, so readers see the old or the new build).
//! When the prompt is declined, Imperium itself is installed for this user only, the user has no
//! administrator rights, or the OS has no elevated install (macOS for now), the build stays the
//! user's own, in the data folder, and the install says why.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use imperium_api::encoding::hex;
use sha2::{Digest, Sha256};

use crate::runtime::{
    GITHUB_API, InstallError, Installed, Place, Progress, Release, Roots, Selection, Verify,
    activate, assemble, expected_sha256, fetch_release, install_first_working,
    install_first_working_at, kept_archives, pack_dir_in, read_active, releases_root,
    safe_file_name, select, server_in, valid_ref,
};

/// The argument that makes the daemon's executable run [`run_helper`] instead of the daemon.
pub const HELPER_ARG: &str = "runtime-promote";
/// The folder under `<data>/runtimes` a build is staged in before it is put machine-wide.
const STAGING: &str = "machine-staging";

/// Why putting a build machine-wide failed. Each kind is also the elevated run's exit code
/// ([`PromoteError::exit_code`]), the only thing it reports: it writes nothing into the user's
/// folders.
#[derive(Debug, thiserror::Error)]
pub enum PromoteError {
    #[error("the install request is not valid: {0}")]
    Request(String),
    #[error("{0} does not match llama.cpp's release")]
    Mismatch(String),
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
    #[error(
        "llama.cpp's release could not be read from api.github.com (contacted directly, \
         ignoring proxies): {0}"
    )]
    Release(String),
    #[error("the machine-wide folder is not administrators-only: {0}")]
    Untrusted(String),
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
            PromoteError::Release(_) => 6,
            PromoteError::Untrusted(_) => 7,
        }
    }

    /// What an exit code of the elevated run means.
    pub fn describe_exit(code: i64) -> String {
        match code {
            3 => "the elevated install refused the request".into(),
            4 => "a downloaded file does not match llama.cpp's release, so nothing was installed \
                  machine-wide"
                .into(),
            5 => "the elevated install could not write the machine-wide folder".into(),
            6 => "the elevated install could not read llama.cpp's release from GitHub (it \
                  contacts api.github.com directly and ignores proxies, so behind a proxy or \
                  offline nothing can be installed machine-wide)"
                .into(),
            7 => "the machine-wide folder can be changed by accounts other than administrators"
                .into(),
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

/// Every file under `dir` with its SHA-256 and size, sorted by path. A link (or anything that is
/// neither a file nor a folder) is refused: a build is plain files.
pub fn tree_digests(dir: &Path) -> std::io::Result<Vec<(String, String, u64)>> {
    let mut files = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), String::new())];
    while let Some((folder, prefix)) = pending.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push((entry.path(), format!("{relative}/")));
            } else if kind.is_file() {
                let (sha256, size) = digest(&mut std::fs::File::open(entry.path())?, None)?;
                files.push((relative, sha256, size));
            } else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{relative} is not a plain file"),
                ));
            }
        }
    }
    files.sort();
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

/// `Ok` when only administrators (or root) can change `path` and every folder above it: on
/// Windows its owner is the system, Administrators or TrustedInstaller and no other account is
/// allowed to write, delete or re-permission it (the first `strict` parts, counted from `path`
/// up, may not even gain a new file, so no DLL can be planted beside a program); on Unix each
/// is owned by root and writable by no one else (a group-writable folder only for group 0).
/// Otherwise why not. Links in `path` are resolved first.
pub fn admin_only(path: &Path, strict: usize) -> Result<(), String> {
    let path =
        std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()))?;
    for (depth, part) in path.ancestors().enumerate() {
        if part.as_os_str().is_empty() {
            continue;
        }
        part_admin_only(part, depth < strict)?;
    }
    Ok(())
}

#[cfg(windows)]
fn part_admin_only(part: &Path, strict: bool) -> Result<(), String> {
    let guard = if strict {
        imperium_ipc::Guard::Contents
    } else {
        imperium_ipc::Guard::Ancestor
    };
    match imperium_ipc::other_writer(part, guard) {
        Ok(None) => Ok(()),
        Ok(Some(who)) => Err(format!("{} can be changed by {who}", part.display())),
        Err(error) => Err(format!("{}: {error}", part.display())),
    }
}

#[cfg(unix)]
fn part_admin_only(part: &Path, _strict: bool) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta =
        std::fs::symlink_metadata(part).map_err(|error| format!("{}: {error}", part.display()))?;
    let mode = meta.mode();
    if meta.uid() != 0 {
        return Err(format!("{} is not owned by root", part.display()));
    }
    if mode & 0o002 != 0 || (mode & 0o020 != 0 && meta.gid() != 0) {
        return Err(format!("{} is writable by others", part.display()));
    }
    Ok(())
}

#[cfg(not(any(windows, unix)))]
fn part_admin_only(part: &Path, _strict: bool) -> Result<(), String> {
    Err(format!(
        "{}: permissions cannot be checked here",
        part.display()
    ))
}

/// Whether the program an elevated install would run (this executable) can be changed only by
/// administrators: it and the folder it is in may not be written, and no folder above it
/// renamed, by another account. Imperium installed for one user (in their own folders) fails,
/// and then nothing is ever run elevated.
pub fn program_admin_only() -> Result<(), String> {
    trusted_program().map(|_| ())
}

/// This executable's path with every link resolved, once [`admin_only`] passed for exactly
/// that path: the path the elevated run is started from, so what was checked is what runs
/// (a link the user controls, such as the folder the daemon was started through, cannot be
/// re-pointed in between). Else why not ([`program_admin_only`]).
pub fn trusted_program() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    checked_program(&exe, |program| admin_only(program, 2))
}

/// `exe` with its links resolved, after `check` passed for that resolved path; it is the path
/// returned, in a form a program can be started from (no `\\?\` prefix where none is needed).
fn checked_program(
    exe: &Path,
    check: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let program =
        dunce::canonicalize(exe).map_err(|error| format!("{}: {error}", exe.display()))?;
    check(&program)?;
    Ok(program)
}

/// Makes the machine-wide `runtimes` folder administrators-only (Windows: a protected list,
/// system and administrators full, users read and run; Unix: mode 0755) and checks that it and
/// every folder above it are ([`admin_only`]).
pub type Secure = fn(&Path) -> Result<(), String>;

/// [`Secure`] for real machine-wide folders.
pub fn secure_machine_folder(runtimes: &Path) -> Result<(), String> {
    #[cfg(windows)]
    imperium_ipc::restrict_folder_to_administrators(runtimes)
        .map_err(|error| format!("{}: {error}", runtimes.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(runtimes, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("{}: {error}", runtimes.display()))?;
    }
    admin_only(runtimes, 1)
}

fn check_selection(selection: &Selection) -> Result<(), PromoteError> {
    if !valid_ref(&selection.release) {
        return Err(PromoteError::Request(format!(
            "{} is not a llama.cpp release",
            selection.release
        )));
    }
    if !valid_pack(&selection.pack) {
        return Err(PromoteError::Request(format!(
            "{} is not a build name",
            selection.pack
        )));
    }
    if selection.assets.is_empty() {
        return Err(PromoteError::Request("the build has no files".into()));
    }
    for asset in &selection.assets {
        if !safe_file_name(&asset.name) {
            return Err(PromoteError::Request(format!(
                "{} is not a release file name",
                asset.name
            )));
        }
        expected_sha256(asset).map_err(|error| PromoteError::Request(error.to_string()))?;
    }
    Ok(())
}

/// Copies the archive at `from` into `to` (inside the administrators-only staging folder),
/// hashing it as it is written, and refuses it unless it is a plain file whose SHA-256 is
/// `expected`. The file is opened without following a link at its own name, and checked to be
/// the file at that name once open; links in the folders above it only change which bytes are
/// read, and those must match the release's digest whatever they are.
fn copy_checked(from: &Path, to: &Path, expected: &str) -> Result<(), PromoteError> {
    let shown = || from.display().to_string();
    let mut source = open_no_follow(from).map_err(io(shown()))?;
    let mut out = std::fs::File::create(to).map_err(io(to.display().to_string()))?;
    let (sha256, _) = digest(&mut source, Some(&mut out)).map_err(io(shown()))?;
    if sha256 != expected {
        return Err(PromoteError::Mismatch(shown()));
    }
    Ok(())
}

#[cfg(windows)]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(not_plain(path));
    }
    Ok(file)
}

#[cfg(unix)]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::MetadataExt;
    let file = std::fs::File::open(path)?;
    let opened = file.metadata()?;
    let named = std::fs::symlink_metadata(path)?;
    if !named.is_file() || (opened.dev(), opened.ino()) != (named.dev(), named.ino()) {
        return Err(not_plain(path));
    }
    Ok(file)
}

#[cfg(not(any(windows, unix)))]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    let file = std::fs::File::open(path)?;
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(not_plain(path));
    }
    Ok(file)
}

fn not_plain(path: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("{} is not a plain file", path.display()),
    )
}

/// Puts `selection`'s build machine-wide under `machine_dir` and switches the machine-wide
/// install to it; returns its `llama-server`. `secure` first makes the `runtimes` folder
/// administrators-only and checks it is. Each of the release's files is copied from `archives`
/// into an administrators-only staging folder beside the releases while it is hashed, refused
/// unless it matches the digest `selection` gives (the release's, as GitHub lists it), and the
/// build is unpacked there from those copies. Nothing else from `archives` is read. A build of
/// the same release already there is kept when identical, else replaced atomically
/// ([`place_build`]). A release older than the machine-wide build in use is refused unless
/// `rollback` says the user asked to roll it back (read once the folder is secured, so from a
/// file only administrators could have written). On any failure the staging folder is removed
/// and the build in use (and `active.json`) is left as it was.
pub fn promote(
    selection: &Selection,
    archives: &Path,
    machine_dir: &Path,
    secure: Secure,
    rollback: bool,
) -> Result<PathBuf, PromoteError> {
    check_selection(selection)?;
    if !archives.is_absolute() {
        return Err(PromoteError::Request(
            "the archives folder is not an absolute path".into(),
        ));
    }
    let (release, pack) = (selection.release.as_str(), selection.pack.as_str());
    let runtimes = machine_dir.join("runtimes");
    create_dirs(&runtimes)?;
    secure(&runtimes).map_err(PromoteError::Untrusted)?;
    if !rollback && let Some(active) = older_than_active(machine_dir, release) {
        return Err(PromoteError::Request(format!(
            "{release} is older than the machine-wide llama.cpp in use ({active}); an older \
             release goes machine-wide only as a rollback ({ROLLBACK_ARG})"
        )));
    }
    let releases = releases_root(machine_dir);
    create_dirs(&releases)?;
    let target = pack_dir_in(machine_dir, release, pack);
    let staging = releases.join(format!(".staging-{release}-{pack}"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir(&staging).map_err(io(staging.display().to_string()))?;
    let placed = build_in(selection, archives, &staging).and_then(|built| {
        normalize_modes(&built)?;
        place_build(&built, &target)
    });
    let _ = std::fs::remove_dir_all(&staging);
    placed?;
    activate(machine_dir, release).map_err(io(format!(
        "switching the machine-wide llama.cpp to {release}"
    )))?;
    readable_by_all(&releases.join("active.json"))?;
    Ok(server_in(&target))
}

/// Copies and checks `selection`'s archives into `staging` and unpacks the build there.
fn build_in(
    selection: &Selection,
    archives: &Path,
    staging: &Path,
) -> Result<PathBuf, PromoteError> {
    let mut copies = Vec::new();
    for asset in &selection.assets {
        let expected =
            expected_sha256(asset).map_err(|error| PromoteError::Request(error.to_string()))?;
        let copy = staging.join(&asset.name);
        copy_checked(&archives.join(&asset.name), &copy, &expected)?;
        copies.push(copy);
    }
    assemble(selection, &copies, staging).map_err(|error| match error {
        InstallError::Io(context, error) => PromoteError::Io(context, error),
        other => PromoteError::Mismatch(other.to_string()),
    })
}

/// Moves the finished `built` folder to `target`. A folder already at `target` is kept when it
/// holds the same files; otherwise it is renamed aside first and removed only once the new build
/// is in place, and renamed back when that fails. The build in use is never deleted before its
/// replacement is there: when it cannot be moved (its files are in use), it stays, whole.
fn place_build(built: &Path, target: &Path) -> Result<(), PromoteError> {
    let shown = || target.display().to_string();
    if std::fs::symlink_metadata(target).is_err() {
        if let Some(parent) = target.parent() {
            create_dirs(parent)?;
        }
        return std::fs::rename(built, target).map_err(io(shown()));
    }
    let new = tree_digests(built).map_err(io(built.display().to_string()))?;
    if tree_digests(target).is_ok_and(|old| old == new) {
        return Ok(());
    }
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let aside = target.with_file_name(format!(".old-{name}"));
    let _ = std::fs::remove_dir_all(&aside);
    std::fs::rename(target, &aside)
        .map_err(io(format!("{} (in use; the build there is kept)", shown())))?;
    if let Err(error) = std::fs::rename(built, target) {
        let _ = std::fs::rename(&aside, target);
        return Err(PromoteError::Io(shown(), error));
    }
    let _ = std::fs::remove_dir_all(&aside);
    Ok(())
}

/// Creates `dir` and its parents; on Unix readable and searchable by everyone, writable by the
/// owner (the administrator) only.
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

/// On Unix: folders 0755, files 0755 when the archive made them executable, else 0644, whatever
/// the umask the elevated run started with. On Windows the files inherit the protected list
/// [`secure_machine_folder`] set.
fn normalize_modes(dir: &Path) -> Result<(), PromoteError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut pending = vec![dir.to_path_buf()];
        while let Some(folder) = pending.pop() {
            set_mode(&folder, 0o755)?;
            for entry in std::fs::read_dir(&folder).map_err(io(folder.display().to_string()))? {
                let entry = entry.map_err(io(folder.display().to_string()))?;
                let meta = std::fs::symlink_metadata(entry.path())
                    .map_err(io(entry.path().display().to_string()))?;
                if meta.is_dir() {
                    pending.push(entry.path());
                } else if meta.is_file() {
                    let executable = meta.permissions().mode() & 0o111 != 0;
                    set_mode(&entry.path(), if executable { 0o755 } else { 0o644 })?;
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), PromoteError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(io(path.display().to_string()))
}

fn readable_by_all(file: &Path) -> Result<(), PromoteError> {
    #[cfg(unix)]
    set_mode(file, 0o644)?;
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

/// What one elevated run puts machine-wide: `pack` of `release` into the machine-wide folder
/// `to`, from the downloaded archives in `archives`. This is the whole command line, so the
/// administrator prompt's details name the release and where it goes, and say `--rollback`
/// when the user asked to roll the machine-wide build back to the older `release` (an older
/// release is refused without it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Promotion {
    pub release: String,
    pub pack: String,
    pub to: PathBuf,
    pub archives: PathBuf,
    pub rollback: bool,
}

impl Promotion {
    /// The elevated run's arguments, after [`HELPER_ARG`].
    pub fn args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "--release".into(),
            self.release.clone().into(),
            "--pack".into(),
            self.pack.clone().into(),
            "--to".into(),
            self.to.clone().into(),
            "--archives".into(),
            self.archives.clone().into(),
        ];
        if self.rollback {
            args.push(ROLLBACK_ARG.into());
        }
        args
    }

    /// `--release <b...> --pack <pack> --to <folder> --archives <folder> [--rollback]`, in that
    /// order and nothing else.
    pub fn parse(mut args: Vec<OsString>) -> Result<Promotion, PromoteError> {
        let usage = || {
            PromoteError::Request(format!(
                "usage: {HELPER_ARG} --release <bNNNN> --pack <build> --to <machine folder> \
                 --archives <folder> [{ROLLBACK_ARG}]"
            ))
        };
        let rollback = args.len() == 9 && args.last().is_some_and(|last| last == ROLLBACK_ARG);
        if rollback {
            args.pop();
        }
        let [f1, release, f2, pack, f3, to, f4, archives]: [OsString; 8] =
            args.try_into().map_err(|_| usage())?;
        if f1 != "--release" || f2 != "--pack" || f3 != "--to" || f4 != "--archives" {
            return Err(usage());
        }
        let release = release.into_string().map_err(|_| usage())?;
        let pack = pack.into_string().map_err(|_| usage())?;
        if !valid_ref(&release) || !valid_pack(&pack) {
            return Err(usage());
        }
        Ok(Promotion {
            release,
            pack,
            to: to.into(),
            archives: archives.into(),
            rollback,
        })
    }
}

/// The elevated run's flag that allows a release older than the machine-wide build in use.
pub const ROLLBACK_ARG: &str = "--rollback";

/// The number of a `b<digits>` release ([`valid_ref`]), which orders releases.
fn release_number(release: &str) -> Option<u64> {
    release.strip_prefix('b')?.parse().ok()
}

/// The machine-wide build in use when it is newer than `release`: installing `release` then
/// goes machine-wide only as a rollback the user asked for, else for this user only.
pub fn machine_wide_newer(roots: &Roots, release: &str) -> Option<String> {
    older_than_active(roots.readable_shared()?, release)
}

/// The machine-wide build in use in `machine_dir` when `release` is older than it.
fn older_than_active(machine_dir: &Path, release: &str) -> Option<String> {
    let active = read_active(machine_dir)?;
    (release_number(release)? < release_number(&active.release)?).then_some(active.release)
}

/// The elevated run (`imperium-core runtime-promote --release ... --pack ... --to ...
/// --archives ...`): reads the release from GitHub itself and [`promote`]s it into this
/// machine's machine-wide folder ([`imperium_config::system_machine_dir`]; `--to` must name
/// exactly that). Returns the exit code: 0 when the build is in place, else
/// [`PromoteError::exit_code`].
pub fn run_helper(args: Vec<OsString>) -> i32 {
    match helper(
        args,
        imperium_config::system_machine_dir(),
        &fetch_from_github,
        secure_machine_folder,
    ) {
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

/// The release `tag` as GitHub's API lists it, read over TLS from [`GITHUB_API`] (never from an
/// address the caller names) with [`helper_client`].
fn fetch_from_github(tag: &str) -> Result<Release, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let http = helper_client()?;
        fetch_release(&http, GITHUB_API, tag)
            .await
            .map_err(|error| error.to_string())
    })
}

/// The only host the elevated run talks to: GitHub's API ([`GITHUB_API`]), which lists the
/// release and its digests. It downloads nothing else; the archives are the user's downloads,
/// checked against those digests.
const HELPER_HOSTS: &[&str] = &["api.github.com"];
/// How many redirects the elevated run follows (GitHub's API redirects a renamed repository).
const HELPER_REDIRECTS: usize = 3;

/// Whether the elevated run follows a redirect to `url` after `previous` redirects: only to
/// `https` on [`HELPER_HOSTS`] (default port), and at most [`HELPER_REDIRECTS`] times.
fn helper_redirect_ok(url: &reqwest::Url, previous: usize) -> Result<(), String> {
    if previous >= HELPER_REDIRECTS {
        return Err("too many redirects".into());
    }
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https" || url.port().is_some() || !HELPER_HOSTS.contains(&host) {
        return Err(format!("redirected to {url}, which is not GitHub's API"));
    }
    Ok(())
}

/// The elevated run's HTTPS client. It runs as an administrator, but in the user's session and
/// with the user's environment and settings, which any program of that user can change; so it
/// takes nothing from them: no proxy (neither the `*_PROXY` variables nor the system setting),
/// only the certificate authorities built into the program (never the user's or the system's
/// certificate stores), `https` only, redirects only to [`HELPER_HOSTS`], and time limits.
fn helper_client() -> Result<reqwest::Client, String> {
    let roots = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .map(|der| reqwest::Certificate::from_der(der.as_ref()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        match helper_redirect_ok(attempt.url(), attempt.previous().len()) {
            Ok(()) => attempt.follow(),
            Err(why) => attempt.error(why),
        }
    });
    reqwest::Client::builder()
        .no_proxy()
        .tls_backend_rustls()
        .tls_certs_only(roots)
        .https_only(true)
        .redirect(redirects)
        .connect_timeout(std::time::Duration::from_secs(30))
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|error| error.to_string())
}

/// [`run_helper`] with its machine-wide folder, its way of reading a release and its [`Secure`]
/// given. Everything that decides what is installed comes from `fetch` and `machine_dir`; the
/// arguments only choose the release and build, and say where the archives are.
fn helper(
    args: Vec<OsString>,
    machine_dir: Option<PathBuf>,
    fetch: &dyn Fn(&str) -> Result<Release, String>,
    secure: Secure,
) -> Result<PathBuf, PromoteError> {
    let promotion = Promotion::parse(args)?;
    let machine_dir = machine_dir
        .ok_or_else(|| PromoteError::Request("this machine has no machine-wide folder".into()))?;
    if promotion.to != machine_dir {
        return Err(PromoteError::Request(format!(
            "{} is not this machine's machine-wide folder ({})",
            promotion.to.display(),
            machine_dir.display()
        )));
    }
    if promotion.rollback {
        eprintln!(
            "imperium-core {HELPER_ARG}: rolling the machine-wide llama.cpp back to {} \
             ({ROLLBACK_ARG})",
            promotion.release
        );
    }
    let release = fetch(&promotion.release).map_err(PromoteError::Release)?;
    if release.tag_name != promotion.release {
        return Err(PromoteError::Release(format!(
            "GitHub returned {:?} for {}",
            release.tag_name, promotion.release
        )));
    }
    let selection = select(&release, &promotion.pack).ok_or_else(|| {
        PromoteError::Request(format!(
            "llama.cpp {} has no {} build",
            promotion.release, promotion.pack
        ))
    })?;
    // A release older than the one in use (a build with a known flaw, say) only with
    // `--rollback`, which the administrator prompt shows ([`promote`] refuses it otherwise).
    promote(
        &selection,
        &promotion.archives,
        &machine_dir,
        secure,
        promotion.rollback,
    )
}

/// How a build is put machine-wide when this process may not write there.
#[derive(Clone, Copy)]
pub struct Elevation {
    /// `Ok` when the program the elevated run starts is administrators-only, else why not
    /// ([`program_admin_only`]); without it nothing is run elevated.
    pub program_trusted: fn() -> Result<(), String>,
    /// Runs the elevated copy; `Ok` once it exited successfully, else why it did not
    /// (declined, no administrator, not supported here).
    pub run: fn(&Promotion) -> Result<(), String>,
    /// Secures and checks the machine-wide `runtimes` folder (in this process's own attempt).
    pub secure: Secure,
}

/// [`Elevation`] through the daemon's own executable: a UAC prompt on Windows, `pkexec` on
/// Linux. macOS has no elevated install yet.
pub const ELEVATE_WITH_HELPER: Elevation = Elevation {
    program_trusted: program_admin_only,
    run: elevate_with_helper,
    secure: secure_machine_folder,
};

/// Starts `imperium-core runtime-promote` elevated for `promotion`, from the path
/// [`trusted_program`] checked just before.
pub fn elevate_with_helper(promotion: &Promotion) -> Result<(), String> {
    let exe = trusted_program().map_err(|why| format!("{PER_MACHINE} ({why})"))?;
    let mut args: Vec<OsString> = vec![HELPER_ARG.into()];
    args.extend(promotion.args());
    let args: Vec<&std::ffi::OsStr> = args.iter().map(OsString::as_os_str).collect();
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

/// Why machine-wide runtimes need a per-machine Imperium, for messages.
const PER_MACHINE: &str = "machine-wide runtimes need Imperium installed for all users \
                           (per-machine), and this Imperium is installed for one user";

/// Where an install of `release` would go machine-wide, for the approval text: the machine-wide
/// releases folder, after an administrator prompt; or why the install stays the user's own.
pub fn machine_wide_offer(roots: &Roots) -> Result<PathBuf, String> {
    let Some(shared) = roots.shared.as_deref() else {
        return Err("a self-contained IMPERIUM_HOME has no machine-wide folder".into());
    };
    if cfg!(not(any(windows, target_os = "linux"))) {
        return Err("this OS has no elevated install yet".into());
    }
    program_admin_only().map_err(|why| format!("{PER_MACHINE} ({why})"))?;
    Ok(releases_root(shared))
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
/// folder and this process may write it or `elevation` succeeds, otherwise in the user's data
/// folder. The build is downloaded, verified and smoke-tested as the user in
/// `<data>/runtimes/machine-staging` first. Nothing the user had installed before is removed.
/// A release older than the machine-wide build in use goes machine-wide only when `rollback`
/// says the user asked to roll that build back for every user; otherwise it is the user's own.
#[allow(clippy::too_many_arguments)]
pub async fn install_for_machine(
    http: &reqwest::Client,
    release: &Release,
    roots: &Roots,
    packs: &[String],
    verify: Verify<'_>,
    progress: Progress<'_>,
    elevation: Elevation,
    rollback: bool,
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
    let staging = roots.user.join("runtimes").join(STAGING);
    let _ = std::fs::remove_dir_all(&staging);
    let place = Place::KeepArchives(staging.clone());
    let installed = install_first_working_at(http, release, &place, packs, verify, progress).await;
    let mut installed = match installed {
        Ok(installed) => installed,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(error);
        }
    };
    let build = pack_dir_in(&staging, &installed.release, &installed.pack);
    let to_machine = match select(release, &installed.pack) {
        None => Err(format!(
            "llama.cpp {} has no {} build",
            installed.release, installed.pack
        )),
        Some(selection) => {
            let archives = kept_archives(&staging, &installed.pack);
            let (build, machine_dir) = (build.clone(), machine_dir.clone());
            tokio::task::spawn_blocking(move || {
                promote_or_elevate(
                    &build,
                    &selection,
                    &archives,
                    &machine_dir,
                    elevation,
                    rollback,
                )
            })
            .await
            .unwrap_or_else(|error| Err(error.to_string()))
        }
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
                    releases_root(&machine_dir).display()
                ),
            })
        }
        Err(why) => {
            tracing::info!(%why, "llama.cpp not installed machine-wide; keeping it for this user");
            keep_for_user(&build, &roots.user, &installed).map(|server| {
                installed.server = server;
                let shadowed = if roots
                    .readable_shared()
                    .is_some_and(|shared| read_active(shared).is_some())
                {
                    "; the machine-wide build stays the one used until an administrator updates \
                     it, or runtime.llamacpp.prefer_user_build is on"
                } else {
                    ""
                };
                Placed {
                    installed,
                    shared: false,
                    note: format!(
                        "installed for this user only, not machine-wide: {why}{shadowed}"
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

/// Puts `selection`'s build machine-wide from the verified `archives`: in this process when it
/// may write there, else through `elevation`, and only when the program it would run elevated
/// is administrators-only. A release older than the machine-wide build in use goes there only
/// when `rollback` says the user asked for it, and then the elevated command line says so.
/// Afterwards the build in place must hold exactly the files of the `build` this user verified
/// and smoke-tested, and be the one `active.json` names.
fn promote_or_elevate(
    build: &Path,
    selection: &Selection,
    archives: &Path,
    machine_dir: &Path,
    elevation: Elevation,
    rollback: bool,
) -> Result<PathBuf, String> {
    let older_than = older_than_active(machine_dir, &selection.release);
    if let Some(active) = &older_than
        && !rollback
    {
        return Err(format!(
            "the machine-wide build {active} is newer than {} (to roll it back for every user, \
             install with --rollback)",
            selection.release
        ));
    }
    match promote(selection, archives, machine_dir, elevation.secure, rollback) {
        Ok(server) => return Ok(server),
        Err(error) if error.needs_elevation() => {}
        Err(error) => return Err(error.to_string()),
    }
    (elevation.program_trusted)().map_err(|why| format!("{PER_MACHINE} ({why})"))?;
    if let Some(active) = &older_than {
        tracing::warn!(
            "asking an administrator to roll the machine-wide llama.cpp back from {active} to {}",
            selection.release
        );
    }
    // `--rollback` only for a release that is older (and so only when the user asked for it).
    let promotion = Promotion {
        release: selection.release.clone(),
        pack: selection.pack.clone(),
        to: machine_dir.to_path_buf(),
        archives: archives.to_path_buf(),
        rollback: older_than.is_some(),
    };
    (elevation.run)(&promotion)?;
    let target = pack_dir_in(machine_dir, &selection.release, &selection.pack);
    let expected = tree_digests(build).map_err(|error| error.to_string())?;
    let found = tree_digests(&target).map_err(|error| error.to_string())?;
    if found != expected {
        return Err("the machine-wide build differs from the one verified here".into());
    }
    if read_active(machine_dir).is_none_or(|active| active.release != selection.release) {
        return Err("the machine-wide install was not switched to the new build".into());
    }
    Ok(server_in(&target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{Asset, official_asset_prefix};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const RELEASE: &str = "b12180";
    const PACK: &str = "windows-x64-cpu";
    const ASSET: &str = "llama-b12180-bin-win-cpu-x64.zip";

    fn trust(_: &Path) -> Result<(), String> {
        Ok(())
    }

    fn distrust(_: &Path) -> Result<(), String> {
        Err("a test says no".into())
    }

    fn zip(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (path, contents) in files {
            zip.start_file(*path, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(contents.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn server_name() -> String {
        format!("llama-server{}", std::env::consts::EXE_SUFFIX)
    }

    /// llama.cpp's archive of a build whose server says `marker`.
    fn official(marker: &str) -> Vec<u8> {
        let server = format!("build/bin/{}", server_name());
        zip(&[
            (server.as_str(), &format!("server {marker}")),
            ("build/bin/ggml.dll", marker),
        ])
    }

    /// The release as GitHub lists it: one asset with `bytes`' digest.
    fn release_of(tag: &str, bytes: &[u8]) -> Release {
        Release {
            tag_name: tag.into(),
            assets: vec![Asset {
                name: ASSET.replace(RELEASE, tag),
                url: format!("{}1", official_asset_prefix(GITHUB_API)),
                size: bytes.len() as u64,
                digest: Some(format!("sha256:{}", hex(&Sha256::digest(bytes)))),
            }],
            api: String::new(),
        }
    }

    /// A downloads folder holding `bytes` as the archive of `tag`.
    fn downloads(dir: &Path, tag: &str, bytes: &[u8]) -> PathBuf {
        let archives = dir.join(format!("archives-{tag}"));
        std::fs::create_dir_all(&archives).unwrap();
        std::fs::write(archives.join(ASSET.replace(RELEASE, tag)), bytes).unwrap();
        archives
    }

    fn selection(tag: &str, bytes: &[u8]) -> Selection {
        select(&release_of(tag, bytes), PACK).unwrap()
    }

    fn server_text(machine: &Path, tag: &str) -> String {
        std::fs::read_to_string(server_in(&pack_dir_in(machine, tag, PACK))).unwrap()
    }

    fn hidden_left(machine: &Path, tag: &str) -> Vec<String> {
        let mut left: Vec<String> = std::fs::read_dir(releases_root(machine))
            .into_iter()
            .flatten()
            .chain(
                std::fs::read_dir(releases_root(machine).join(tag))
                    .into_iter()
                    .flatten(),
            )
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        left.sort();
        left
    }

    #[test]
    fn a_release_archive_is_checked_unpacked_and_switched_to() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("machine");
        let bytes = official("one");
        let archives = downloads(dir.path(), RELEASE, &bytes);
        let server = promote(
            &selection(RELEASE, &bytes),
            &archives,
            &machine,
            trust,
            false,
        )
        .unwrap();
        assert_eq!(server, server_in(&pack_dir_in(&machine, RELEASE, PACK)));
        assert_eq!(server_text(&machine, RELEASE), "server one");
        assert!(
            pack_dir_in(&machine, RELEASE, PACK)
                .join("imperium-runtime.json")
                .is_file()
        );
        assert_eq!(read_active(&machine).unwrap().release, RELEASE);
        assert!(hidden_left(&machine, RELEASE).is_empty());
        // The user's downloads are read, never changed.
        assert!(archives.join(ASSET).is_file());
    }

    #[test]
    fn an_update_switches_and_keeps_the_build_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("machine");
        let old = official("old");
        promote(
            &selection("b100", &old),
            &downloads(dir.path(), "b100", &old),
            &machine,
            trust,
            false,
        )
        .unwrap();
        let new = official("new");
        promote(
            &selection("b200", &new),
            &downloads(dir.path(), "b200", &new),
            &machine,
            trust,
            false,
        )
        .unwrap();
        let active = read_active(&machine).unwrap();
        assert_eq!(
            (active.release.as_str(), active.previous.as_deref()),
            ("b200", Some("b100"))
        );
        assert_eq!(server_text(&machine, "b200"), "server new");
        assert_eq!(server_text(&machine, "b100"), "server old");
        assert!(!releases_root(&machine).join("active.json.tmp").exists());
    }

    /// F1: what the user's side hands over (the archive, here self-consistent with a manifest it
    /// could also have written) is checked against the release's own digest, which the user's
    /// side does not provide; a forged archive puts nothing machine-wide.
    #[test]
    fn a_forged_archive_is_refused_and_nothing_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("machine");
        let real = official("real");
        let forged = official("trojan");
        let archives = downloads(dir.path(), RELEASE, &forged);
        // The elevated run reads the release (and its digests) itself.
        let fetch = |tag: &str| Ok(release_of(tag, &real));
        let promotion = Promotion {
            release: RELEASE.into(),
            pack: PACK.into(),
            to: machine.clone(),
            archives: archives.clone(),
            rollback: false,
        };
        let error = helper(promotion.args(), Some(machine.clone()), &fetch, trust).unwrap_err();
        assert!(matches!(error, PromoteError::Mismatch(_)), "{error}");
        assert_eq!(error.exit_code(), 4);
        assert!(read_active(&machine).is_none());
        assert!(!releases_root(&machine).join(RELEASE).exists());
        assert!(hidden_left(&machine, RELEASE).is_empty());
        // The same archive the release lists goes through.
        std::fs::write(archives.join(ASSET), &real).unwrap();
        helper(promotion.args(), Some(machine.clone()), &fetch, trust).unwrap();
        assert_eq!(server_text(&machine, RELEASE), "server real");
    }

    /// F1/F3: the command line carries no digests, file lists or request files, and its
    /// destination must be this machine's own machine-wide folder.
    #[test]
    fn the_elevated_run_takes_only_a_release_a_build_and_this_machines_folder() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("machine");
        let bytes = official("x");
        let fetch = |tag: &str| Ok(release_of(tag, &bytes));
        let good = Promotion {
            release: RELEASE.into(),
            pack: PACK.into(),
            to: machine.clone(),
            archives: downloads(dir.path(), RELEASE, &bytes),
            rollback: false,
        };
        assert_eq!(Promotion::parse(good.args()).unwrap(), good);
        let shown: Vec<String> = good
            .args()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(shown.contains(&RELEASE.to_string()));
        assert!(shown.contains(&machine.display().to_string()));
        let mut extra = good.args();
        extra.extend(["--sha256".into(), "0".repeat(64).into()]);
        let old_style: Vec<OsString> = vec![
            "--request".into(),
            dir.path().join("request.json").into(),
            "--sha256".into(),
            "0".repeat(64).into(),
        ];
        let mut bad_release = good.args();
        bad_release[1] = "../b1".into();
        let mut bad_pack = good.args();
        bad_pack[3] = "../cpu".into();
        for args in [extra, old_style, bad_release, bad_pack] {
            let error = helper(args, Some(machine.clone()), &fetch, trust).unwrap_err();
            assert!(matches!(error, PromoteError::Request(_)), "{error}");
        }
        let elsewhere = Promotion {
            to: dir.path().join("elsewhere"),
            ..good.clone()
        };
        let error = helper(elsewhere.args(), Some(machine.clone()), &fetch, trust).unwrap_err();
        assert!(matches!(error, PromoteError::Request(_)), "{error}");
        // GitHub naming another release is refused too.
        let other = |_: &str| Ok(release_of("b1", &bytes));
        let error = helper(good.args(), Some(machine.clone()), &other, trust).unwrap_err();
        assert!(matches!(error, PromoteError::Release(_)), "{error}");
        assert!(!machine.exists());
    }

    /// N2: the elevated run installs a release older than the machine-wide build in use only
    /// when its command line (the one the administrator prompt shows) says `--rollback`.
    #[test]
    fn an_older_release_is_installed_machine_wide_only_as_a_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("machine");
        let new = official("new");
        promote(
            &selection("b200", &new),
            &downloads(dir.path(), "b200", &new),
            &machine,
            trust,
            false,
        )
        .unwrap();
        let old = official("old");
        let fetch = |tag: &str| Ok(release_of(tag, &old));
        let older = Promotion {
            release: "b100".into(),
            pack: PACK.into(),
            to: machine.clone(),
            archives: downloads(dir.path(), "b100", &old),
            rollback: false,
        };
        let error = helper(older.args(), Some(machine.clone()), &fetch, trust).unwrap_err();
        assert!(matches!(error, PromoteError::Request(_)), "{error}");
        assert!(error.to_string().contains(ROLLBACK_ARG), "{error}");
        assert_eq!(read_active(&machine).unwrap().release, "b200");
        assert!(!releases_root(&machine).join("b100").exists());
        // The flag is on the command line, last, and nowhere else.
        let rollback = Promotion {
            rollback: true,
            ..older.clone()
        };
        let args = rollback.args();
        assert_eq!(args.last().unwrap(), ROLLBACK_ARG);
        assert_eq!(Promotion::parse(args.clone()).unwrap(), rollback);
        let mut early = args.clone();
        early.rotate_right(1);
        let error = helper(early, Some(machine.clone()), &fetch, trust).unwrap_err();
        assert!(matches!(error, PromoteError::Request(_)), "{error}");
        helper(args, Some(machine.clone()), &fetch, trust).unwrap();
        assert_eq!(read_active(&machine).unwrap().release, "b100");
        assert_eq!(server_text(&machine, "b100"), "server old");
        // The same or a newer release needs no flag.
        assert_eq!(older_than_active(&machine, "b100"), None);
        assert_eq!(older_than_active(&machine, "b300"), None);
        assert_eq!(older_than_active(&machine, "b99"), Some("b100".into()));
    }

    /// N1: the elevated run follows redirects only to `https` on GitHub's API, a few times.
    #[test]
    fn the_elevated_run_is_redirected_only_to_githubs_api() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        let api = "https://api.github.com/repositories/1/releases/tags/b1";
        assert!(helper_redirect_ok(&url(api), 0).is_ok());
        assert!(helper_redirect_ok(&url(api), HELPER_REDIRECTS - 1).is_ok());
        assert!(helper_redirect_ok(&url(api), HELPER_REDIRECTS).is_err());
        for refused in [
            "http://api.github.com/repos/ggml-org/llama.cpp/releases/tags/b1",
            "https://api.github.com:8443/repos/ggml-org/llama.cpp/releases/tags/b1",
            "https://github.com/ggml-org/llama.cpp/releases/tag/b1",
            "https://api.github.com.example.net/releases/tags/b1",
            "https://example.net/releases/tags/b1",
            "https://127.0.0.1/releases/tags/b1",
        ] {
            assert!(helper_redirect_ok(&url(refused), 0).is_err(), "{refused}");
        }
        // The client builds with the certificate authorities in the program.
        assert!(webpki_root_certs::TLS_SERVER_ROOT_CERTS.len() > 50);
        helper_client().unwrap();
    }

    /// Set (to a proxy's address) only in the child process of
    /// [`the_elevated_runs_client_ignores_proxy_settings`].
    const PROXY_CHILD: &str = "IMPERIUM_TEST_HELPER_PROXY_CHILD";

    /// N1: with every proxy variable naming a local proxy, the elevated run's client never
    /// contacts it, while a default client does (so the variables are in effect). Run in a
    /// child process, so the variables reach nothing else.
    #[test]
    fn the_elevated_runs_client_ignores_proxy_settings() {
        use std::io::BufRead;
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", proxy.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let mut hosts = Vec::new();
            proxy.set_nonblocking(true).unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while std::time::Instant::now() < until {
                match proxy.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let mut line = String::new();
                        let mut reader = std::io::BufReader::new(&stream);
                        let _ = reader.read_line(&mut line);
                        hosts.push(line.trim().to_string());
                        let _ = (&stream).write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n");
                        if line.contains("default.invalid") {
                            break;
                        }
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
                }
            }
            hosts
        });
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "runtime_shared::tests::proxy_child",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(PROXY_CHILD, &address);
        for name in [
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            child.env(name, &address);
        }
        child.env_remove("NO_PROXY").env_remove("no_proxy");
        let output = child.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        let hosts = seen.join().unwrap();
        assert_eq!(hosts.len(), 1, "{hosts:?}");
        assert!(hosts[0].contains("default.invalid"), "{hosts:?}");
    }

    #[test]
    #[ignore = "run by the_elevated_runs_client_ignores_proxy_settings in a child process"]
    fn proxy_child() {
        assert!(
            std::env::var_os(PROXY_CHILD).is_some(),
            "run it through its parent test"
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // No proxy: the name does not resolve, and nothing reaches the proxy.
            let helper = helper_client().unwrap();
            assert!(helper.get("https://helper.invalid/").send().await.is_err());
            // A default client goes through the proxy, which refuses.
            let default = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap();
            assert!(
                default
                    .get("https://default.invalid/")
                    .send()
                    .await
                    .is_err()
            );
        });
    }

    /// N3: the elevated run is started from the very path that was checked: the program's path
    /// with links resolved, not a path through a link the user could re-point.
    #[test]
    fn the_program_checked_is_the_program_started() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("imperium-core.exe"), "program").unwrap();
        let link = dir.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&real)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        let checked = std::cell::RefCell::new(Vec::new());
        let program = checked_program(&link.join("imperium-core.exe"), |path| {
            checked.borrow_mut().push(path.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert_eq!(checked.into_inner(), vec![program.clone()]);
        assert_eq!(
            program,
            dunce::canonicalize(real.join("imperium-core.exe")).unwrap()
        );
        assert!(!program.starts_with(&link));
        assert!(!program.to_string_lossy().starts_with(r"\\?\"));
        // A refused check starts nothing.
        let refused = checked_program(&link.join("imperium-core.exe"), |_| Err("no".into()));
        assert_eq!(refused, Err("no".to_string()));
    }

    /// F5: a machine-wide folder that is not administrators-only is not written to.
    #[test]
    fn an_untrusted_machine_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("machine");
        let bytes = official("x");
        let error = promote(
            &selection(RELEASE, &bytes),
            &downloads(dir.path(), RELEASE, &bytes),
            &machine,
            distrust,
            false,
        )
        .unwrap_err();
        assert!(matches!(error, PromoteError::Untrusted(_)), "{error}");
        assert!(!error.needs_elevation());
        assert!(!releases_root(&machine).exists());
    }

    #[test]
    fn a_users_own_folder_is_not_administrators_only() {
        let dir = tempfile::tempdir().unwrap();
        assert!(admin_only(dir.path(), 1).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_own_programs_are_administrators_only() {
        let system = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        admin_only(&system.join("System32").join("cmd.exe"), 2).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn system_programs_are_root_only() {
        admin_only(Path::new("/bin/sh"), 2).unwrap();
    }

    /// F4: replacing a build of the same release never leaves part of one. Where the old build's
    /// files are in use (a running server holds them on Windows), the old build stays whole and
    /// in use; otherwise the new one is switched to whole.
    #[test]
    fn replacing_a_build_in_use_is_all_or_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("machine");
        let bytes = official("new");
        let target = pack_dir_in(&machine, RELEASE, PACK);
        // A damaged earlier copy of the same release and build, in use.
        std::fs::create_dir_all(target.join("bin")).unwrap();
        std::fs::write(server_in(&target), "server old").unwrap();
        std::fs::write(target.join("bin").join("ggml.dll"), "old").unwrap();
        std::fs::write(target.join("bin").join("extra.dll"), "old").unwrap();
        activate(&machine, RELEASE).unwrap();
        let held = hold(&target.join("bin").join("ggml.dll"));
        let result = promote(
            &selection(RELEASE, &bytes),
            &downloads(dir.path(), RELEASE, &bytes),
            &machine,
            trust,
            false,
        );
        let files = tree_digests(&target).unwrap();
        let names: Vec<&str> = files.iter().map(|(path, _, _)| path.as_str()).collect();
        match result {
            Err(error) => {
                assert!(
                    error.needs_elevation() || matches!(error, PromoteError::Io(..)),
                    "{error}"
                );
                assert_eq!(
                    names,
                    [
                        "bin/extra.dll",
                        "bin/ggml.dll",
                        &format!("bin/{}", server_name())
                    ]
                );
                assert_eq!(server_text(&machine, RELEASE), "server old");
            }
            Ok(_) => {
                assert!(!names.contains(&"bin/extra.dll"), "{names:?}");
                assert_eq!(server_text(&machine, RELEASE), "server new");
            }
        }
        assert_eq!(read_active(&machine).unwrap().release, RELEASE);
        drop(held);
        // Once nothing holds it, the replacement goes through and nothing is left aside.
        promote(
            &selection(RELEASE, &bytes),
            &downloads(dir.path(), RELEASE, &bytes),
            &machine,
            trust,
            false,
        )
        .unwrap();
        assert_eq!(server_text(&machine, RELEASE), "server new");
        assert!(
            hidden_left(&machine, RELEASE).is_empty(),
            "{:?}",
            hidden_left(&machine, RELEASE)
        );
    }

    /// Opens `file` so that it can be read but not deleted or renamed while open, as Windows
    /// holds a running program's files.
    fn hold(file: &Path) -> std::fs::File {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(1) // FILE_SHARE_READ only
                .open(file)
                .unwrap()
        }
        #[cfg(not(windows))]
        std::fs::File::open(file).unwrap()
    }

    /// F7: an archive that is a link (to a file the user could not otherwise read, as the
    /// elevated run could) is refused, not followed. Symbolic links need Developer Mode or an
    /// administrator on Windows; a hard link needs neither and is checked there instead (it is
    /// the same file, so its bytes must still match the release).
    #[test]
    fn a_linked_archive_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("machine");
        let bytes = official("x");
        let archives = downloads(dir.path(), RELEASE, &bytes);
        let archive = archives.join(ASSET);
        let secret = dir.path().join("secret.zip");
        std::fs::rename(&archive, &secret).unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&secret, &archive);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&secret, &archive);
        match linked {
            Ok(()) => {
                let error = promote(
                    &selection(RELEASE, &bytes),
                    &archives,
                    &machine,
                    trust,
                    false,
                )
                .unwrap_err();
                assert!(matches!(error, PromoteError::Io(..)), "{error}");
                assert!(read_active(&machine).is_none());
            }
            Err(_) => {
                // No symbolic links here (Windows without Developer Mode): a junction for the
                // folder instead, whose target's bytes are what get checked.
                std::fs::remove_dir_all(&archives).unwrap();
                let real = dir.path().join("real");
                std::fs::create_dir_all(&real).unwrap();
                std::fs::write(real.join(ASSET), official("forged")).unwrap();
                let made = std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(&archives)
                    .arg(&real)
                    .output()
                    .unwrap();
                assert!(made.status.success(), "{made:?}");
                let error = promote(
                    &selection(RELEASE, &bytes),
                    &archives,
                    &machine,
                    trust,
                    false,
                )
                .unwrap_err();
                assert!(matches!(error, PromoteError::Mismatch(_)), "{error}");
                assert!(read_active(&machine).is_none());
            }
        }
    }

    /// The in-process path (a daemon that may write the machine-wide folder) refuses an older
    /// release as the elevated run does, unless the user asked for a rollback.
    #[test]
    fn promoting_in_process_rolls_back_only_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("machine");
        let new = official("new");
        promote(
            &selection("b200", &new),
            &downloads(dir.path(), "b200", &new),
            &machine,
            trust,
            false,
        )
        .unwrap();
        let old = official("old");
        let archives = downloads(dir.path(), "b100", &old);
        let error =
            promote(&selection("b100", &old), &archives, &machine, trust, false).unwrap_err();
        assert!(matches!(error, PromoteError::Request(_)), "{error}");
        assert_eq!(read_active(&machine).unwrap().release, "b200");
        assert!(!releases_root(&machine).join("b100").exists());
        promote(&selection("b100", &old), &archives, &machine, trust, true).unwrap();
        assert_eq!(read_active(&machine).unwrap().release, "b100");
        assert_eq!(server_text(&machine, "b100"), "server old");
    }

    static ROLLBACK_ASKED: AtomicUsize = AtomicUsize::new(0);
    static ROLLBACK_SHOWN: std::sync::Mutex<Vec<Vec<OsString>>> = std::sync::Mutex::new(Vec::new());

    fn record_rollback(promotion: &Promotion) -> Result<(), String> {
        ROLLBACK_ASKED.fetch_add(1, Ordering::SeqCst);
        ROLLBACK_SHOWN.lock().unwrap().push(promotion.args());
        Err("declined".into())
    }

    /// An older release is not offered to an administrator unless the user asked for a
    /// rollback; when they did, the elevated command line (what the prompt shows) says
    /// `--rollback`.
    #[test]
    fn only_a_rollback_the_user_asked_for_is_put_to_an_administrator() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dir.path().join("machine");
        let new = official("new");
        promote(
            &selection("b200", &new),
            &downloads(dir.path(), "b200", &new),
            &machine,
            trust,
            false,
        )
        .unwrap();
        let old = official("old");
        let archives = downloads(dir.path(), "b100", &old);
        // This process cannot stage the build (a file is in the way), so it would need an
        // administrator.
        std::fs::write(
            releases_root(&machine).join(format!(".staging-b100-{PACK}")),
            "",
        )
        .unwrap();
        let elevation = Elevation {
            program_trusted: || Ok(()),
            run: record_rollback,
            secure: trust,
        };
        let build = dir.path().join("build");
        let why = promote_or_elevate(
            &build,
            &selection("b100", &old),
            &archives,
            &machine,
            elevation,
            false,
        )
        .unwrap_err();
        assert!(why.contains("machine-wide build b200 is newer"), "{why}");
        assert_eq!(ROLLBACK_ASKED.load(Ordering::SeqCst), 0);
        let why = promote_or_elevate(
            &build,
            &selection("b100", &old),
            &archives,
            &machine,
            elevation,
            true,
        )
        .unwrap_err();
        assert_eq!(why, "declined");
        assert_eq!(ROLLBACK_ASKED.load(Ordering::SeqCst), 1);
        let shown = ROLLBACK_SHOWN.lock().unwrap();
        assert_eq!(shown[0].last().unwrap(), ROLLBACK_ARG);
        assert_eq!(read_active(&machine).unwrap().release, "b200");
    }

    #[test]
    fn a_failed_github_read_says_the_elevated_run_ignores_proxies() {
        let why = PromoteError::describe_exit(PromoteError::Release("x".into()).exit_code().into());
        assert!(why.contains("api.github.com"), "{why}");
        assert!(why.contains("ignores proxies"), "{why}");
    }

    static ELEVATED: AtomicUsize = AtomicUsize::new(0);

    fn count_elevation(_: &Promotion) -> Result<(), String> {
        ELEVATED.fetch_add(1, Ordering::SeqCst);
        Err("declined".into())
    }

    fn per_user_program() -> Result<(), String> {
        Err("the program folder can be changed by S-1-5-21-test".into())
    }

    /// F2: when the program the elevated run would start is not administrators-only (Imperium
    /// installed for one user), nothing is run elevated and the reason names a per-machine
    /// install.
    #[test]
    fn a_per_user_imperium_never_elevates() {
        let dir = tempfile::tempdir().unwrap();
        // A machine-wide folder this process cannot create (a file is in the way), as Program
        // Files is for a user.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "").unwrap();
        let machine = blocker.join("machine");
        let bytes = official("x");
        let archives = downloads(dir.path(), RELEASE, &bytes);
        let build = dir.path().join("build");
        let elevation = Elevation {
            program_trusted: per_user_program,
            run: count_elevation,
            secure: trust,
        };
        let why = promote_or_elevate(
            &build,
            &selection(RELEASE, &bytes),
            &archives,
            &machine,
            elevation,
            false,
        )
        .unwrap_err();
        assert!(why.contains("per-machine"), "{why}");
        assert_eq!(ELEVATED.load(Ordering::SeqCst), 0);
        // With an administrators-only program the prompt is asked for.
        let elevation = Elevation {
            program_trusted: || Ok(()),
            ..elevation
        };
        let why = promote_or_elevate(
            &build,
            &selection(RELEASE, &bytes),
            &archives,
            &machine,
            elevation,
            false,
        )
        .unwrap_err();
        assert_eq!(why, "declined");
        assert_eq!(ELEVATED.load(Ordering::SeqCst), 1);
    }
}
