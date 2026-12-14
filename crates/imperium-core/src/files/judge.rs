//! The judged open (what is judged is exactly what was opened) and the guarded-target
//! judgement.
//!
//! A file is opened in a fixed order. The parent folder first, through the held root, which
//! follows no link out of the root; then the target relative to the parent without following
//! its last component (a last component that is a link inside the folders is read, and the open
//! starts again from its target, a few hops at most); then the checks that need the handle: it
//! must be a regular file, on the parent's device, and its link count is read. The parent's
//! final path comes from the open handle, not from the spelling asked for, and so does the
//! identity chain of its ancestors: on Unix built upward with `openat(fd, "..")` from the
//! descriptor, on Windows from the handle's final path. What [`judge`] refuses or asks about is
//! therefore the folders actually opened, whatever they were called when the request was
//! written and however a link, a short name, a trailing dot or the case of a name spelled them.

use std::io;
use std::path::{Component, Path, PathBuf};

use cap_std::fs::{Dir, File, Metadata, OpenOptions};
use imperium_policy::permissions::{CallKind, Target, floor_path_patterns, safety_floor};
use imperium_protocol::methods::FileNeeds;
use imperium_tools::file_locks::{self, hooks};

use super::{FilesError, open, read};

/// Links followed at the last component before the open gives up.
const MAX_HOPS: usize = 8;
/// Folders climbed when the identity chain is built; a deeper path is refused.
const MAX_DEPTH: usize = 4096;

/// What `fstat` said about the target, read from the handle that is read from.
#[derive(Debug, Clone)]
pub(super) struct FileMeta {
    pub size: u64,
    pub modified_ms: u64,
    pub file_id: String,
    pub links: u64,
}

/// A target opened in the judged order, or the place a new file would be made.
pub(super) struct Opened {
    /// The folder the name is in, held for the rest of the operation.
    #[allow(dead_code)]
    pub parent: Dir,
    /// The target's name in `parent`.
    #[allow(dead_code)]
    pub name: String,
    /// The target, when it exists.
    pub file: Option<File>,
    pub meta: Option<FileMeta>,
    /// The final path of `parent`, as its handle names it.
    #[allow(dead_code)]
    pub parent_path: PathBuf,
    /// `parent_path` and the name (the file handle's own final path when it exists).
    pub final_path: PathBuf,
    /// The identities of the folders from `parent` up to the file system's root.
    pub chain: Vec<String>,
}

/// Opens `names` below `root` in the judged order. `canonical` is the root's recorded path
/// (only for the barrier hooks and the Windows name checks).
pub(super) fn open(root: &Dir, canonical: &Path, names: &[&str]) -> Result<Opened, FilesError> {
    if names.is_empty() {
        return Err(FilesError::NotAFile);
    }
    #[cfg(windows)]
    for name in names {
        if name.ends_with(['.', ' ']) {
            return Err(FilesError::BadPath(format!(
                "{name:?} ends in a dot or a space, which Windows would drop"
            )));
        }
    }
    let mut names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    for _ in 0..=MAX_HOPS {
        let (name, parent_names) = names.split_last().ok_or(FilesError::NotAFile)?;
        let parent = open_parent(root, parent_names)?;
        hooks::park_blocking("after_parent_open", &canonical.join(names.join("/")));
        match parent.symlink_metadata(name) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return missing(parent, name.clone());
            }
            Err(error) => return Err(read::open_error(root, &relative(&names), &error)),
            Ok(found) if found.file_type().is_symlink() => {
                names = follow_link(&parent, parent_names, name)?;
                continue;
            }
            Ok(_) => {}
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            // The file is checked before anything is read; a pipe must not wait for a writer.
            options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        }
        let file = match parent.open_with(name, &options) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return missing(parent, name.clone());
            }
            Err(error) => return Err(read::open_error(root, &relative(&names), &error)),
        };
        hooks::park_blocking("after_open", &canonical.join(names.join("/")));
        let metadata = file.metadata().map_err(FilesError::Io)?;
        if !metadata.is_file() {
            return Err(FilesError::NotAFile);
        }
        let parent_metadata = parent.dir_metadata().map_err(FilesError::Io)?;
        if device(&metadata) != device(&parent_metadata) {
            return Err(FilesError::Open(
                "the file is on another volume than its folder (a mount point); it is not shown"
                    .to_owned(),
            ));
        }
        let meta = FileMeta {
            size: metadata.len(),
            modified_ms: read::modified_ms(&metadata),
            file_id: open::identity_of(&metadata).map_err(FilesError::Io)?,
            links: links(&metadata),
        };
        let std_parent = parent.try_clone().map_err(FilesError::Io)?.into_std_file();
        let parent_path = final_path_of(&std_parent)?;
        let chain = identity_chain(&std_parent, &parent_path)?;
        let final_path = match file.try_clone().map(File::into_std) {
            Ok(std_file) => final_path_of(&std_file).unwrap_or_else(|_| parent_path.join(name)),
            Err(_) => parent_path.join(name),
        };
        #[cfg(windows)]
        check_short_names(&names, &final_path, canonical)?;
        return Ok(Opened {
            parent,
            name: name.clone(),
            file: Some(file),
            meta: Some(meta),
            parent_path,
            final_path,
            chain,
        });
    }
    Err(FilesError::Open(
        "too many links in a row at the end of the path".to_owned(),
    ))
}

fn missing(parent: Dir, name: String) -> Result<Opened, FilesError> {
    let std_parent = parent.try_clone().map_err(FilesError::Io)?.into_std_file();
    let parent_path = final_path_of(&std_parent)?;
    let chain = identity_chain(&std_parent, &parent_path)?;
    Ok(Opened {
        final_path: parent_path.join(&name),
        parent,
        name,
        file: None,
        meta: None,
        parent_path,
        chain,
    })
}

fn relative(names: &[String]) -> PathBuf {
    names.iter().collect()
}

/// The parent folder of a target: the root itself, or the folder below it, opened by the held
/// root, which refuses a link that leaves it.
fn open_parent(root: &Dir, names: &[String]) -> Result<Dir, FilesError> {
    if names.is_empty() {
        return root.try_clone().map_err(FilesError::Io);
    }
    let path = relative(names);
    root.open_dir(&path)
        .map_err(|error| read::open_error(root, &path, &error))
}

/// The names of the file a link as the last component leads to, below the root.
fn follow_link(
    parent: &Dir,
    parent_names: &[String],
    name: &str,
) -> Result<Vec<String>, FilesError> {
    let target = parent
        .read_link_contents(name)
        .map_err(|error| FilesError::Open(error.to_string()))?;
    let mut names: Vec<String> = parent_names.to_vec();
    for component in target.components() {
        match component {
            Component::Normal(part) => names.push(
                part.to_str()
                    .ok_or_else(|| FilesError::BadPath("a link's target is not valid text".into()))?
                    .to_owned(),
            ),
            Component::CurDir => {}
            Component::ParentDir => {
                if names.pop().is_none() {
                    return Err(FilesError::Outside);
                }
            }
            // An absolute target (a Windows junction is one) is not followed, as in every read.
            Component::RootDir | Component::Prefix(_) => return Err(FilesError::Outside),
        }
    }
    if names.is_empty() {
        return Err(FilesError::NotAFile);
    }
    Ok(names)
}

fn final_path_of(file: &std::fs::File) -> Result<PathBuf, FilesError> {
    file_locks::final_path(file)
        .map(|path| file_locks::plain(&path))
        .map_err(|error| FilesError::Open(format!("the file's place could not be read: {error}")))
}

#[cfg(unix)]
fn device(metadata: &Metadata) -> u64 {
    use cap_std::fs::MetadataExt;
    metadata.dev()
}

#[cfg(windows)]
fn device(metadata: &Metadata) -> u64 {
    use cap_primitives::fs::_WindowsByHandle;
    metadata.volume_serial_number().map_or(0, u64::from)
}

#[cfg(unix)]
fn links(metadata: &Metadata) -> u64 {
    use cap_std::fs::MetadataExt;
    metadata.nlink()
}

#[cfg(windows)]
fn links(metadata: &Metadata) -> u64 {
    use cap_primitives::fs::_WindowsByHandle;
    metadata.number_of_links().map_or(1, u64::from)
}

/// The identities of `parent` and every folder above it, nearest first.
#[cfg(unix)]
fn identity_chain(parent: &std::fs::File, _path: &Path) -> Result<Vec<String>, FilesError> {
    use rustix::fs::{Mode, OFlags, openat};
    use std::os::unix::fs::MetadataExt;
    let identity = |file: &std::fs::File| -> Result<(u64, u64), FilesError> {
        let metadata = file.metadata().map_err(FilesError::Io)?;
        Ok((metadata.dev(), metadata.ino()))
    };
    let mut chain = Vec::new();
    let mut here = parent.try_clone().map_err(FilesError::Io)?;
    let (mut dev, mut ino) = identity(&here)?;
    chain.push(format!("u:{dev:x}:{ino:x}"));
    for _ in 0..MAX_DEPTH {
        let up = openat(
            &here,
            "..",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|error| FilesError::Open(error.to_string()))?;
        let up = std::fs::File::from(up);
        let (up_dev, up_ino) = identity(&up)?;
        // The root is its own parent.
        if (up_dev, up_ino) == (dev, ino) {
            return Ok(chain);
        }
        chain.push(format!("u:{up_dev:x}:{up_ino:x}"));
        (dev, ino) = (up_dev, up_ino);
        here = up;
    }
    Err(FilesError::Open("the folder is nested too deeply".into()))
}

/// The identities of `parent` and every folder above it, nearest first: each ancestor of the
/// handle's final path opened by handle, its volume serial number and file index read.
#[cfg(windows)]
fn identity_chain(_parent: &std::fs::File, path: &Path) -> Result<Vec<String>, FilesError> {
    let mut chain = Vec::new();
    for ancestor in path.ancestors().take(MAX_DEPTH) {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let dir = Dir::open_ambient_dir(ancestor, cap_std::ambient_authority())
            .map_err(|error| FilesError::Open(error.to_string()))?;
        chain.push(open::identity(&dir).map_err(FilesError::Io)?);
    }
    Ok(chain)
}

/// A requested name that is a short (8.3) name, or differs from the stored one, is refused: the
/// final path from the handle names the long form.
#[cfg(windows)]
fn check_short_names(names: &[String], final_path: &Path, root: &Path) -> Result<(), FilesError> {
    let Ok(below) = final_path.strip_prefix(root) else {
        return Ok(());
    };
    let stored: Vec<String> = below
        .components()
        .filter_map(|part| part.as_os_str().to_str().map(str::to_lowercase))
        .collect();
    for name in names.iter().filter(|name| name.contains('~')) {
        if !stored.contains(&name.to_lowercase()) {
            return Err(FilesError::BadPath(format!(
                "{name:?} is a short (8.3) name; use the file's own name"
            )));
        }
    }
    Ok(())
}

/// The daemon's folders as identities, recorded when the daemon started (a folder made later is
/// recorded the first time it is seen).
#[derive(Debug, Default)]
pub(super) struct DaemonFolders {
    entries: std::sync::Mutex<Vec<Recorded>>,
}

#[derive(Debug)]
struct Recorded {
    path: PathBuf,
    allowed: bool,
    id: Option<String>,
}

impl DaemonFolders {
    /// Takes `refused` (`<data>`, `<config>`) and `allowed` (the folders of sessions inside
    /// them: `workspaces.root`, the worktree folders) on, and identifies any not yet identified.
    pub(crate) fn record(&self, refused: &[PathBuf], allowed: &[PathBuf]) {
        let mut entries = super::locked(&self.entries);
        for (paths, allowed) in [(refused, false), (allowed, true)] {
            for path in paths {
                match entries.iter_mut().find(|known| known.path == *path) {
                    Some(known) => known.allowed = allowed,
                    None => entries.push(Recorded {
                        path: path.clone(),
                        allowed,
                        id: None,
                    }),
                }
            }
        }
        for entry in entries.iter_mut().filter(|entry| entry.id.is_none()) {
            entry.id = identity_of_path(&entry.path);
        }
    }

    fn ids(&self, allowed: bool) -> Vec<String> {
        super::locked(&self.entries)
            .iter()
            .filter(|entry| entry.allowed == allowed)
            .filter_map(|entry| entry.id.clone())
            .collect()
    }
}

fn identity_of_path(path: &Path) -> Option<String> {
    let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority()).ok()?;
    open::identity(&dir).ok()
}

/// The identities of the git folder and the common git folder of the repository `root` is in
/// (empty when it is in none, or git cannot say).
pub(super) fn git_folder_ids(root: &Path) -> Vec<String> {
    let output = crate::safe_git::run(crate::safe_git::command(root).args([
        "rev-parse",
        "--path-format=absolute",
        "--git-dir",
        "--git-common-dir",
    ]));
    let Ok(output) = output else {
        return Vec::new();
    };
    let mut ids: Vec<String> = Vec::new();
    for line in crate::safe_git::text(&output).lines() {
        if let Some(id) = identity_of_path(Path::new(line.trim()))
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    ids
}

/// What the judgement found about a target.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Verdict {
    /// Why `files.write` would refuse the file; `None` when it would not.
    pub refusal: Option<String>,
    pub needs: Option<FileNeeds>,
}

/// What the judgement needs besides the opened target.
pub(super) struct Context<'a> {
    pub folders: &'a DaemonFolders,
    /// The identities of the git folders of the root's repository, and its common folder.
    pub git_ids: &'a [String],
    /// The root's recorded path, below which names are harness-judged.
    pub root: &'a Path,
}

/// Judges an opened target: refused, asking, or free. Only what was opened is judged.
pub(super) fn judge(opened: &Opened, context: &Context<'_>) -> Verdict {
    let absolute = opened.final_path.to_string_lossy().replace('\\', "/");
    let fold = cfg!(any(windows, target_os = "macos"));
    let named = |part: &str, wanted: &str| {
        if fold {
            part.eq_ignore_ascii_case(wanted)
        } else {
            part == wanted
        }
    };
    if absolute.split('/').any(|part| named(part, ".git")) {
        return refused("a file in a git folder is not edited here");
    }
    // The daemon's own folders, by identity whatever they are called.
    let refused_ids = context.folders.ids(false);
    let allowed_ids = context.folders.ids(true);
    let git_hit = opened
        .chain
        .iter()
        .any(|id| context.git_ids.iter().any(|git| git == id));
    if git_hit {
        return refused("a file in a repository's git folder is not edited here");
    }
    if let Some(at) = opened
        .chain
        .iter()
        .position(|id| refused_ids.iter().any(|known| known == id))
    {
        let sessions_folder = opened.chain[..at]
            .iter()
            .any(|id| allowed_ids.iter().any(|known| known == id));
        if !sessions_folder {
            return refused("a file of the daemon's own folders is not edited here");
        }
    }
    if opened.meta.as_ref().is_some_and(|meta| meta.links > 1) {
        return refused(
            "This file has other names (hard links), as files in package stores such as pnpm's \
             and uv's do; editing it here would change them too.",
        );
    }
    let below = opened
        .final_path
        .strip_prefix(context.root)
        .unwrap_or(&opened.final_path)
        .to_string_lossy()
        .replace('\\', "/");
    let parts: Vec<&str> = below.split('/').filter(|part| !part.is_empty()).collect();
    let last = parts.last().copied().unwrap_or_default();
    let harness = parts.iter().any(|part| {
        named(part, ".imperium") || named(part, ".claude") || named(part, ".claude-plugin")
    }) || named(last, ".mcp.json")
        || imperium_policy::permissions::project_extension_file(&absolute);
    if harness {
        return Verdict {
            refusal: None,
            needs: Some(FileNeeds::Harness),
        };
    }
    let target = Target::Path {
        absolute,
        relative: None,
    };
    if safety_floor(CallKind::Edit, &target) {
        // A file the floor guards by name holds secrets; one it guards otherwise is in a
        // folder the daemon protects.
        if floor_pattern_names(last) {
            return Verdict {
                refusal: None,
                needs: Some(FileNeeds::Secret),
            };
        }
        return refused("a file in a folder the daemon protects is not edited here");
    }
    Verdict::default()
}

fn refused(why: &str) -> Verdict {
    Verdict {
        refusal: Some(why.to_owned()),
        needs: None,
    }
}

/// Whether a file name is one of the safety floor's secret-file patterns.
fn floor_pattern_names(name: &str) -> bool {
    let name = name.to_lowercase();
    floor_path_patterns()
        .iter()
        .any(|pattern| wildcard(&pattern.to_lowercase(), &name))
}

/// `*` matches any run of characters; nothing else is special.
fn wildcard(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    if !text.ends_with(last) {
        return false;
    }
    for middle in &parts[1..parts.len() - 1] {
        match rest.find(middle) {
            Some(at) => rest = &rest[at + middle.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_floors_secret_names_match_with_a_wildcard() {
        for name in [
            ".env",
            ".env.local",
            "server.pem",
            "my.key",
            "id_rsa",
            "id_rsa.pub",
            ".npmrc",
        ] {
            assert!(floor_pattern_names(name), "{name}");
        }
        for name in ["env", "readme.md", "keyboard.rs", "key", "a.pem.txt"] {
            assert!(!floor_pattern_names(name), "{name}");
        }
    }
}
