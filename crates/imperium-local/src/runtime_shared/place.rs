use super::*;

pub(super) fn check_selection(selection: &Selection) -> Result<(), PromoteError> {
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
pub(super) fn copy_checked(from: &Path, to: &Path, expected: &str) -> Result<(), PromoteError> {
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
pub(super) fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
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
pub(super) fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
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
pub(super) fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    let file = std::fs::File::open(path)?;
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(not_plain(path));
    }
    Ok(file)
}

pub(super) fn not_plain(path: &Path) -> std::io::Error {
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
pub(super) fn build_in(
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
pub(super) fn place_build(built: &Path, target: &Path) -> Result<(), PromoteError> {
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
pub(super) fn create_dirs(dir: &Path) -> Result<(), PromoteError> {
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
pub(super) fn normalize_modes(dir: &Path) -> Result<(), PromoteError> {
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
pub(super) fn set_mode(path: &Path, mode: u32) -> Result<(), PromoteError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(io(path.display().to_string()))
}

pub(super) fn readable_by_all(file: &Path) -> Result<(), PromoteError> {
    #[cfg(unix)]
    set_mode(file, 0o644)?;
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}
