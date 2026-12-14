//! Listing one folder through a held directory: names, kinds and sizes, links not followed.

use std::io::{self, Read};
use std::path::Path;

use cap_std::fs::{Dir, OpenOptions};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use imperium_protocol::methods::{FileEntry, FileEntryKind, FilesListResult};

use super::FilesError;

/// The longest `.gitignore` read; more is not applied (a hostile file must not cost memory).
const MAX_IGNORE_FILE: u64 = 1024 * 1024;

/// Most entries one listing returns.
pub const MAX_ENTRIES: usize = 2000;

/// Most entries read from one folder before sorting, so the cut keeps the first by order (not
/// by directory order) while a huge folder still costs bounded memory.
const MAX_SCANNED: usize = 50_000;

/// The `.gitignore` files that apply to a folder: one matcher per folder from the root down to
/// the listed one, each read through the held directory (so a link out is never followed).
struct Ignores {
    /// Shallowest first; each with how many leading names of the listed path its folder is.
    levels: Vec<(usize, Gitignore)>,
}

impl Ignores {
    fn load(dir: &Dir, names: &[&str]) -> Self {
        let mut levels = Vec::new();
        for depth in 0..=names.len() {
            let mut relative: std::path::PathBuf = names[..depth].iter().collect();
            relative.push(".gitignore");
            if let Some(text) = read_ignore(dir, &relative) {
                let mut builder = GitignoreBuilder::new("");
                for line in text.lines() {
                    // A bad pattern is skipped, as git skips it.
                    let _ = builder.add_line(None, line);
                }
                if let Ok(matcher) = builder.build() {
                    levels.push((depth, matcher));
                }
            }
        }
        Self { levels }
    }

    /// Whether `below` (names under the listed folder; the last is the entry itself) is hidden:
    /// the deepest file with an opinion decides, as in git.
    fn hides(&self, names: &[&str], below: &[&str], is_dir: bool) -> bool {
        let full: Vec<&str> = names.iter().chain(below).copied().collect();
        // Each folder on the way hides everything under it when it is itself ignored.
        for end in 1..=full.len() {
            let is_dir = end < full.len() || is_dir;
            if self.decide(&full[..end], is_dir) == Some(true) {
                return true;
            }
        }
        false
    }

    fn decide(&self, full: &[&str], is_dir: bool) -> Option<bool> {
        for (depth, matcher) in self.levels.iter().rev() {
            if *depth >= full.len() {
                continue;
            }
            let relative: std::path::PathBuf = full[*depth..].iter().collect();
            let found = matcher.matched(&relative, is_dir);
            if found.is_ignore() {
                return Some(true);
            }
            if found.is_whitelist() {
                return Some(false);
            }
        }
        None
    }
}

/// A `.gitignore` as text, when it is a regular file the held directory can reach.
fn read_ignore(dir: &Dir, relative: &Path) -> Option<String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        // A pipe named `.gitignore` must not make the listing wait.
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let file = dir.open_with(relative, &options).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_IGNORE_FILE).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether `path` is absolute and names a local file the plain way (a drive or a rooted path),
/// never a network share, device or pipe path, which resolving would open.
fn is_local_absolute(path: &Path) -> bool {
    use std::path::Component;
    let mut parts = path.components();
    match parts.next() {
        #[cfg(windows)]
        Some(Component::Prefix(prefix)) => {
            matches!(
                prefix.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            ) && matches!(parts.next(), Some(Component::RootDir))
        }
        #[cfg(not(windows))]
        Some(Component::Prefix(_)) => false,
        Some(Component::RootDir) => cfg!(not(windows)),
        _ => false,
    }
}

/// Whether the link `name` in `target` leaves the root, or cannot be shown to stay inside it.
///
/// A held directory refuses an absolute link target (a Windows junction is one) however
/// harmless, so such a target is resolved here: it stays inside only when it canonicalises to a
/// place under the root's own canonical path `root`. One that resolves elsewhere, or not at all,
/// leaves it.
fn leaves_root(target: &Dir, name: &str, root: Option<&Path>) -> bool {
    match target.metadata(name) {
        Ok(_) => false,
        // A link to nothing leads nowhere, so nowhere outside.
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        // Refused as outside, or anything unexpected: closed unless an absolute target is
        // shown to lie under the root.
        Err(_) => {
            let Some(root) = root else { return true };
            let Ok(destination) = target.read_link_contents(name) else {
                return true;
            };
            // Only a plain drive or rooted path is opened to resolve it: a UNC or device
            // path chosen by whoever made the link could reach out over the network.
            if !is_local_absolute(&destination) {
                return true;
            }
            !std::fs::canonicalize(&destination).is_ok_and(|found| found.starts_with(root))
        }
    }
}

/// Lists the folder `names` (checked spellings; the root when empty) below `dir`: folders
/// first, then by name. A link is reported as a link, with its own metadata, and marked when
/// it leads outside. Entries a `.gitignore` hides (and `.git`) are left out unless
/// `show_ignored`, and then marked.
pub(super) fn list(
    dir: &Dir,
    root: Option<&Path>,
    names: &[&str],
    show_ignored: bool,
) -> Result<FilesListResult, FilesError> {
    let folder;
    let target = if names.is_empty() {
        dir
    } else {
        let relative: std::path::PathBuf = names.iter().collect();
        folder = dir
            .open_dir(&relative)
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => FilesError::Missing,
                io::ErrorKind::PermissionDenied if error.to_string().contains("outside") => {
                    FilesError::Outside
                }
                _ if dir.metadata(&relative).is_ok_and(|found| !found.is_dir()) => {
                    FilesError::BadPath(format!("{:?} is not a folder", names.join("/")))
                }
                _ => FilesError::Open(error.to_string()),
            })?;
        &folder
    };
    let ignores = Ignores::load(dir, names);
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in target.entries().map_err(FilesError::Io)? {
        let entry = entry.map_err(FilesError::Io)?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        // The entry's own metadata: a link is not followed.
        let metadata = target.symlink_metadata(&name).ok();
        let kind = match &metadata {
            Some(found) if found.file_type().is_symlink() => FileEntryKind::Link,
            Some(found) if found.is_dir() => FileEntryKind::Folder,
            Some(found) if found.is_file() => FileEntryKind::File,
            _ => FileEntryKind::Other,
        };
        let ignored =
            name == ".git" || ignores.hides(names, &[name.as_str()], kind == FileEntryKind::Folder);
        if ignored && !show_ignored {
            continue;
        }
        if entries.len() == MAX_SCANNED {
            truncated = true;
            break;
        }
        let size = match (&metadata, kind) {
            (Some(found), FileEntryKind::File) => found.len(),
            _ => 0,
        };
        let modified_ms = metadata
            .as_ref()
            .and_then(|found| found.modified().ok())
            .map(cap_std::time::SystemTime::into_std)
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            });
        let link_outside = kind == FileEntryKind::Link && leaves_root(target, &name, root);
        entries.push(FileEntry {
            name,
            kind,
            size,
            modified_ms,
            ignored,
            link_outside,
        });
    }
    entries.sort_by(|a, b| {
        (a.kind != FileEntryKind::Folder)
            .cmp(&(b.kind != FileEntryKind::Folder))
            .then_with(|| a.name.cmp(&b.name))
    });
    if entries.len() > MAX_ENTRIES {
        entries.truncate(MAX_ENTRIES);
        truncated = true;
    }
    Ok(FilesListResult { entries, truncated })
}
