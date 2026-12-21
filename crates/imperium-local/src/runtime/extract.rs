use super::*;

/// Builds `selection`'s folder in `staging` from its verified `archives` (in the order of its
/// assets): llama.cpp's archive unpacked as `bin/`, its companions' files merged in beside
/// `llama-server`, and `imperium-runtime.json` recording the assets. Returns the build's folder.
/// The same archives always give the same folder, so the machine-wide install can build it again
/// from archives it checked itself.
pub(crate) fn assemble(
    selection: &Selection,
    archives: &[PathBuf],
    staging: &Path,
) -> Result<PathBuf, InstallError> {
    let pack = selection.pack.as_str();
    let mut unpacked = Vec::new();
    for (index, archive) in archives.iter().enumerate() {
        let into = staging.join(format!("unpacked-{index}"));
        extract(archive, &into)?;
        unpacked.push(into);
    }
    let main = selection
        .assets
        .first()
        .ok_or_else(|| InstallError::MissingServer(pack.to_string()))?;
    let first = unpacked
        .first()
        .ok_or_else(|| InstallError::MissingServer(main.name.clone()))?;
    let server_dir =
        find_server_dir(first, 3).ok_or_else(|| InstallError::MissingServer(main.name.clone()))?;
    let built = staging.join(archive_name(pack));
    let bin = built.join("bin");
    std::fs::create_dir_all(&built).map_err(io(built.display().to_string()))?;
    std::fs::rename(&server_dir, &bin).map_err(io(bin.display().to_string()))?;
    // The CUDA runtime libraries go beside llama-server, where it looks for them.
    for companion in &unpacked[1..] {
        merge_into(&content_root(companion), &bin)?;
    }
    for folder in &unpacked {
        let _ = std::fs::remove_dir_all(folder);
    }
    let manifest = serde_json::json!({
        "llama_cpp_ref": selection.release,
        "repository": LLAMA_CPP_REPOSITORY,
        "assets": selection.assets.iter().map(|asset| serde_json::json!({
            "name": asset.name,
            "digest": asset.digest,
        })).collect::<Vec<_>>(),
    });
    let manifest_path = built.join("imperium-runtime.json");
    std::fs::write(&manifest_path, manifest.to_string())
        .map_err(io(manifest_path.display().to_string()))?;
    Ok(built)
}

/// What one archive may unpack to. An archive that goes past any limit is refused with
/// `InvalidData` and the staging folder holding the partial tree is removed.
///
/// llama.cpp's largest release (a CUDA build plus its runtime libraries) unpacks to a few GiB in
/// a few hundred files, so the real limits leave generous headroom while still stopping a
/// decompression bomb or an archive of millions of entries from filling the disk. Sizes are
/// counted from the bytes actually written or decompressed, never from sizes an entry declares.
/// The one declared figure used is a zip entry's compressed size, which bounds the ratio check
/// (the zip crate reads no more than that from the file). Sparse tar entries, whose holes would
/// expand without being counted, are refused.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    /// Total bytes unpacked from one archive (for a tar, decompressed bytes including headers).
    pub(super) bytes: u64,
    /// Entries (files, folders and links) in one archive.
    pub(super) entries: usize,
    /// A zip entry over this many bytes must not expand more than `ratio` times its compressed
    /// size.
    pub(super) ratio_floor: u64,
    /// The largest uncompressed-to-compressed ratio allowed for a zip entry over `ratio_floor`.
    pub(super) ratio: u64,
}

/// The limits for real installs: 8 GiB, 20 000 entries, and no entry over 100 MB that expands
/// more than 200:1.
pub(super) const LIMITS: Limits = Limits {
    bytes: 8 << 30,
    entries: 20_000,
    ratio_floor: 100_000_000,
    ratio: 200,
};

pub(super) fn over_limit(message: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

pub(super) fn too_many_bytes(limits: Limits) -> std::io::Error {
    over_limit(format!(
        "archive unpacks to more than {} bytes",
        limits.bytes
    ))
}

/// Unpacks a `.zip` or `.tar.gz`; both refuse entries that would land outside `into` and
/// archives that go past [`LIMITS`].
pub(crate) fn extract(archive: &Path, into: &Path) -> Result<(), InstallError> {
    extract_counting(archive, into).map(|_skipped| ())
}

/// [`extract`], also returning how many entries were skipped because their names mean something
/// else on Windows (see [`windows_unsafe_name`]).
pub(crate) fn extract_counting(archive: &Path, into: &Path) -> Result<usize, InstallError> {
    let context = || format!("unpacking {}", archive.display());
    let file = std::fs::File::open(archive).map_err(io(archive.display().to_string()))?;
    std::fs::create_dir_all(into).map_err(io(into.display().to_string()))?;
    if archive.extension().is_some_and(|ext| ext == "zip") {
        extract_zip(file, into, LIMITS).map_err(io(context()))
    } else {
        extract_tar(flate2::read::GzDecoder::new(file), into, LIMITS).map_err(io(context()))
    }
}

/// Fails with `InvalidData` once more than `left` bytes have been read through it, and records
/// that it did so in `tripped` so the cause survives whatever wraps the error.
pub(super) struct CappedReader<R> {
    inner: R,
    left: u64,
    tripped: std::rc::Rc<std::cell::Cell<bool>>,
}

impl<R: std::io::Read> std::io::Read for CappedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buf)?;
        match self.left.checked_sub(read as u64) {
            Some(left) => self.left = left,
            None => {
                self.tripped.set(true);
                return Err(over_limit("archive is over the byte limit".into()));
            }
        }
        Ok(read)
    }
}

/// Whether a file name means something else on Windows: a drive or alternate data stream (`:`),
/// a trailing dot or space, or a reserved device name (`CON`, `NUL`, `COM1`, ...) with any
/// extension. Refused in every archive, so one made on another system cannot reach a device or
/// hide a stream on Windows.
pub(super) fn windows_unsafe_name(name: &str) -> bool {
    if name.contains(':') || name.ends_with('.') || name.ends_with(' ') {
        return true;
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        upper
            .strip_prefix(prefix)
            .is_some_and(|digit| digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit())
    })
}

/// Whether any component of `path` is a name Windows reads as a device or a data stream.
pub(super) fn has_windows_unsafe_component(path: &Path) -> bool {
    path.components().any(|part| {
        matches!(part, std::path::Component::Normal(name) if windows_unsafe_name(&name.to_string_lossy()))
    })
}

/// Refuses tar entries other than regular files, folders and links that stay inside the archive:
/// sparse files, devices, FIFOs and unknown types (which the tar crate would write as regular
/// files), and symlinks or hard links whose target is absolute or contains `..`.
pub(super) fn check_tar_entry<R: std::io::Read>(entry: &tar::Entry<'_, R>) -> std::io::Result<()> {
    use std::path::Component;
    let kind = entry.header().entry_type();
    let name = || String::from_utf8_lossy(&entry.path_bytes()).into_owned();
    let refuse = |why: &str| over_limit(format!("refusing tar entry {:?}: {why}", name()));
    if kind.is_gnu_sparse() {
        return Err(refuse("sparse files are not allowed"));
    }
    // `git archive` and some posix tars lead with a pax global header; the tar crate writes
    // nothing for it.
    if kind.is_pax_global_extensions() {
        return Ok(());
    }
    if kind.is_symlink() || kind.is_hard_link() {
        let target = entry
            .link_name()?
            .ok_or_else(|| refuse("link has no target"))?;
        if !target
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(refuse("link target is absolute or contains `..`"));
        }
        return Ok(());
    }
    if kind.is_file() || kind.is_dir() || kind.is_contiguous() {
        return Ok(());
    }
    Err(refuse("not a regular file, folder or link"))
}

/// Unpacks a tar stream into `into`. The tar crate's own path checks apply to each entry
/// (`unpack_in` skips an entry that would leave `into`, which is refused here), the entry count
/// is capped, and the decompressed stream is capped, so a small archive cannot expand without
/// bound. Long-name and pax headers are read whole by the tar crate, but only from that capped
/// stream. Entries are unpacked one at a time, so the crate's deferred handling of read-only
/// folders (applied after the whole archive) is lost; llama.cpp's folders are 0755.
pub(super) fn extract_tar(
    reader: impl std::io::Read,
    into: &Path,
    limits: Limits,
) -> std::io::Result<usize> {
    let tripped = std::rc::Rc::new(std::cell::Cell::new(false));
    let capped = CappedReader {
        inner: reader,
        left: limits.bytes,
        tripped: tripped.clone(),
    };
    let unpack = || -> std::io::Result<usize> {
        let mut skipped = 0;
        let mut archive = tar::Archive::new(capped);
        for (count, entry) in archive.entries()?.enumerate() {
            if count >= limits.entries {
                return Err(over_limit(format!(
                    "archive holds more than {} entries",
                    limits.entries
                )));
            }
            let mut entry = entry?;
            check_tar_entry(&entry)?;
            // The archive is checked against a digest the caller pinned, so an entry whose name
            // Windows would read as a device or a data stream is skipped, not a reason to refuse
            // the whole archive (SearXNG ships files named `...searxng.conf:socket`). Traversal,
            // links and the other refusals above are decided before this.
            if let Ok(path) = entry.path()
                && has_windows_unsafe_component(&path)
            {
                tracing::info!(entry = %path.display(), "skipped a tar entry with a Windows-reserved name");
                skipped += 1;
                continue;
            }
            if !entry.unpack_in(into)? {
                let name = entry.path_bytes().into_owned();
                return Err(over_limit(format!(
                    "refusing tar entry {:?}: path escapes the destination",
                    String::from_utf8_lossy(&name)
                )));
            }
        }
        Ok(skipped)
    };
    unpack().map_err(|error| {
        if tripped.get() {
            too_many_bytes(limits)
        } else {
            error
        }
    })
}

/// Unpacks a zip into `into`, writing only regular files and folders beneath it.
///
/// Entries with an absolute path, a `..` component or a drive prefix are refused, as are symlinks
/// and any other non-regular entry (a FIFO or device entry, which the zip crate would otherwise
/// write as an ordinary file), so nothing can land or link outside `into`. Files are created
/// exclusively, so an entry can never be written through an existing link. The entry count and
/// the bytes actually written are held to `limits`.
pub(super) fn extract_zip(
    file: std::fs::File,
    into: &Path,
    limits: Limits,
) -> std::io::Result<usize> {
    use std::io::Read;
    use std::path::Component;
    let refuse = |name: &str, why: &str| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("refusing zip entry {name:?}: {why}"),
        )
    };
    let mut archive = zip::ZipArchive::new(file).map_err(std::io::Error::other)?;
    if archive.len() > limits.entries {
        return Err(over_limit(format!(
            "archive holds more than {} entries",
            limits.entries
        )));
    }
    let mut written_total = 0u64;
    let mut skipped = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(std::io::Error::other)?;
        let name = entry
            .name()
            .map_err(|_| refuse("?", "unreadable entry name"))?
            .into_owned();
        if name.split(['/', '\\']).any(|part| part == "..") {
            return Err(refuse(&name, "contains `..`"));
        }
        let bytes = name.as_bytes();
        if name.starts_with(['/', '\\']) || (bytes.len() > 1 && bytes[1] == b':') {
            return Err(refuse(&name, "path is absolute"));
        }
        // `..` and absolute paths are refused above. A name Windows reads as a device or a data
        // stream is skipped, as in a tar. This is checked on the raw name, before `enclosed_name`,
        // which on Windows rejects a `:` component as if it escaped the destination.
        if name.split(['/', '\\']).any(windows_unsafe_name) {
            tracing::info!(entry = %name, "skipped a zip entry with a Windows-reserved name");
            skipped += 1;
            continue;
        }
        let relative = entry
            .enclosed_name()
            .ok_or_else(|| refuse(&name, "path escapes the destination"))?;
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(refuse(&name, "path is absolute or has a prefix"));
        }
        // Only regular files and folders. `is_file` is just "not a folder and not a symlink", so
        // a FIFO or device entry has to be refused by its unix file type.
        if entry.is_symlink() {
            return Err(refuse(&name, "symlinks are not allowed"));
        }
        if let Some(kind) = entry.unix_mode().map(|mode| mode & 0o170_000) {
            let allowed = kind == 0 || kind == 0o100_000 || (kind == 0o040_000 && entry.is_dir());
            if !allowed {
                return Err(refuse(&name, "not a regular file or folder"));
            }
        }
        let target = into.join(&relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if !entry.is_file() {
            return Err(refuse(&name, "not a regular file"));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Read one byte past the allowance, so exceeding it is seen without writing much more.
        let remaining = limits.bytes - written_total;
        let ratio_cap = entry
            .compressed_size()
            .saturating_mul(limits.ratio)
            .max(limits.ratio_floor);
        let allowed = remaining.min(ratio_cap);
        let mut out = std::fs::File::create_new(&target)?;
        let written = std::io::copy(&mut (&mut entry).take(allowed + 1), &mut out)?;
        drop(out);
        if written > allowed {
            return Err(if allowed == remaining {
                too_many_bytes(limits)
            } else {
                refuse(&name, "expands too much for its compressed size")
            });
        }
        written_total += written;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    Ok(skipped)
}

/// The folder holding `llama-server`, searched `depth` folders deep.
pub(super) fn find_server_dir(dir: &Path, depth: usize) -> Option<PathBuf> {
    let exe = format!("llama-server{}", std::env::consts::EXE_SUFFIX);
    // A symlinked server or folder is not followed.
    if std::fs::symlink_metadata(dir.join(&exe)).is_ok_and(|meta| meta.is_file()) {
        return Some(dir.to_path_buf());
    }
    if depth == 0 {
        return None;
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    dirs.iter()
        .find_map(|child| find_server_dir(child, depth - 1))
}

/// `dir`, or the single folder it holds (repeatedly), so an archive's top folder is skipped.
pub(super) fn content_root(dir: &Path) -> PathBuf {
    let mut dir = dir.to_path_buf();
    loop {
        let entries: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        match entries.as_slice() {
            [only] if only.is_dir() => dir = only.clone(),
            _ => return dir,
        }
    }
}

/// Moves everything in `from` into `into`, replacing what is there.
pub(super) fn merge_into(from: &Path, into: &Path) -> Result<(), InstallError> {
    for entry in std::fs::read_dir(from).map_err(io(from.display().to_string()))? {
        let entry = entry.map_err(io(from.display().to_string()))?;
        let target = into.join(entry.file_name());
        if target.is_dir() {
            let _ = std::fs::remove_dir_all(&target);
        } else if target.exists() {
            let _ = std::fs::remove_file(&target);
        }
        std::fs::rename(entry.path(), &target).map_err(io(target.display().to_string()))?;
    }
    Ok(())
}
