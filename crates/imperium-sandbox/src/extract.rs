//! Result extraction: what changed in the copy, what may never reach the host, and writing the
//! rest back. It reads only the run folder (after the sandboxed tree is gone) with the same
//! link-safe opens as the copy, so it does not depend on the backend that confined the commands.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path},
    sync::atomic::{AtomicU64, Ordering},
};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{
    OpenHook, SandboxError,
    fsx::{Dir, FileInfo, Kind},
    manifest::{Manifest, ManifestEntry, hash_file, hex},
    names::{HostRules, NameProblem, component_problem},
    paths::{canonical, is_secret_name, key, within},
    walk::{FileSlot, Visitor, walk},
};

/// A file larger than this is never applied to the host.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
}

/// One path that differs between the copy's starting manifest and its end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    pub path: String,
    pub status: ChangeStatus,
    /// The SHA-256 of the copy's file (none for a deletion or a link).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The copy's file size (the starting size for a deletion).
    pub bytes: u64,
}

/// Why a change is never applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalReason {
    /// A symbolic link, junction or other reparse point.
    Link,
    /// A FIFO, socket or device.
    Special,
    /// Under `.git/` (hooks and config would run on the host).
    GitInternal,
    /// A path the safety floor protects: secret names and what the daemon loads as the project's
    /// own configuration (`.imperium/`, `.claude/`, `.mcp.json`, plugin manifests and hooks).
    FloorPath,
    /// A name the host cannot hold (a reserved Windows name, `..`).
    InvalidName,
    /// A name NTFS resolves to another one (8.3 short name, trailing dot or space, a stream).
    NtfsAlias,
    /// Differs from another path only by case, on a host that ignores case.
    CaseCollision,
    /// A file larger than [`MAX_FILE_BYTES`].
    TooLarge,
    /// Past the total the run may bring back.
    TotalTooLarge,
    /// Changed or vanished between the walk and the open.
    Unreadable,
    /// A folder on the host side is a link.
    ParentLink,
    /// The host folder's real path lies outside the workspace.
    OutsideWorkspace,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub path: String,
    pub reason: RefusalReason,
}

/// A host path that changed during the run, or cannot take the change; it is left alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Conflict {
    pub path: String,
    pub reason: String,
}

/// What a run changed in its copy.
#[derive(Clone, Debug, Serialize)]
pub struct Extraction {
    /// Every added, modified or deleted path, in path order.
    pub changes: Vec<Change>,
    /// The paths that will never be applied (links, `.git/`, floor paths, bad names, size).
    pub refused: Vec<Refusal>,
    /// The copy's final manifest.
    pub manifest: Manifest,
    pub manifest_sha256: String,
}

#[derive(Clone)]
pub struct ExtractOptions {
    pub rules: HostRules,
    /// The most a run may bring back in total (0 = no limit).
    pub max_total_bytes: u64,
    /// The largest file that may be brought back.
    pub max_file_bytes: u64,
    /// Test seam: called before each file of the copy is opened.
    #[doc(hidden)]
    pub open_hook: Option<OpenHook>,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            rules: HostRules::current(),
            max_total_bytes: 0,
            max_file_bytes: MAX_FILE_BYTES,
            open_hook: None,
        }
    }
}

// ---- Which paths may be applied -----------------------------------------------------------

fn folded(text: &str, rules: HostRules) -> String {
    if rules.case_insensitive {
        text.to_lowercase()
    } else {
        text.to_owned()
    }
}

fn components_problem(rel: &str, rules: HostRules) -> Option<RefusalReason> {
    for part in rel.split('/') {
        match component_problem(part, rules) {
            Some(NameProblem::GitInternal) => return Some(RefusalReason::GitInternal),
            Some(NameProblem::Invalid) => return Some(RefusalReason::InvalidName),
            Some(NameProblem::NtfsAlias) => return Some(RefusalReason::NtfsAlias),
            None => {}
        }
        if folded(part, rules) == ".imperium" {
            return Some(RefusalReason::FloorPath);
        }
    }
    None
}

/// Why `rel` (a path in the copy, with `/`) may never be written to the host, by its spelling.
#[must_use]
pub fn refuse_reason(rel: &str, rules: HostRules) -> Option<RefusalReason> {
    if let Some(reason) = components_problem(rel, rules) {
        return Some(reason);
    }
    if daemon_loaded_project_path(rel) {
        return Some(RefusalReason::FloorPath);
    }
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if is_secret_name(name) || crate::copy::is_extra_secret(name) {
        return Some(RefusalReason::FloorPath);
    }
    None
}

/// One part of a copy path as a host that folds names would see it: lowercased, without a
/// `:stream` and without trailing dots or spaces. Applied on every host, so a spelling that one
/// filesystem treats as the same folder cannot slip past the check on another.
fn host_folded(part: &str) -> String {
    let name = part.split(':').next().unwrap_or_default();
    name.trim_end_matches(['.', ' ']).to_lowercase()
}

/// Whether `rel` is something the daemon loads, unconfined, as a project's own configuration or
/// extensions: anything under `.imperium/` or `.claude/` (settings with hooks, skills, commands,
/// agents, hook scripts), `.mcp.json`, a plugin's `.claude-plugin/` manifest and its
/// `hooks/hooks.json`, at any depth. Such a change is never written back to the host, whatever
/// the host's case rules and whichever separator the name uses; the user makes it themselves.
/// The safety floor's own list ([`imperium_policy::permissions::project_extension_file`]) is
/// consulted too, so the two cannot drift apart.
fn daemon_loaded_project_path(rel: &str) -> bool {
    let normal = rel.replace('\\', "/");
    if imperium_policy::permissions::project_extension_file(&normal) {
        return true;
    }
    let parts: Vec<String> = normal
        .split('/')
        .filter(|part| !part.is_empty())
        .map(host_folded)
        .collect();
    let folders = &parts[..parts.len().saturating_sub(1)];
    folders
        .iter()
        .any(|part| part == ".imperium" || part == ".claude" || part == ".claude-plugin")
        || parts.last().is_some_and(|name| name == ".mcp.json")
        || parts
            .windows(2)
            .any(|pair| pair[0] == "hooks" && pair[1] == "hooks.json")
}

// ---- The walk of the copy -----------------------------------------------------------------

#[derive(Default)]
struct Reading {
    manifest: Manifest,
    problems: Vec<Refusal>,
    seen: BTreeSet<String>,
}

impl Visitor for Reading {
    fn dir(&mut self, _rel: &str) -> Result<bool, SandboxError> {
        Ok(true)
    }

    fn file(&mut self, rel: &str, slot: &FileSlot<'_>) -> Result<(), SandboxError> {
        self.seen.insert(rel.to_owned());
        match slot.open().and_then(|(mut file, info)| {
            let (sha256, size) = hash_file(&mut file)?;
            Ok((sha256, size, info))
        }) {
            Ok((sha256, size, info)) => {
                self.manifest.insert(
                    rel.to_owned(),
                    ManifestEntry::File {
                        size,
                        sha256,
                        nlink: info.nlink,
                    },
                );
            }
            Err(_) => self.problems.push(Refusal {
                path: rel.to_owned(),
                reason: RefusalReason::Unreadable,
            }),
        }
        Ok(())
    }

    fn link(&mut self, rel: &str, target: Option<String>) -> Result<(), SandboxError> {
        self.seen.insert(rel.to_owned());
        self.manifest.insert(
            rel.to_owned(),
            ManifestEntry::Link {
                target: target.unwrap_or_default(),
            },
        );
        Ok(())
    }

    fn special(&mut self, rel: &str, what: &'static str) -> Result<(), SandboxError> {
        self.seen.insert(rel.to_owned());
        let reason = if what == "non_utf8_name" || what == "too_deep" {
            RefusalReason::InvalidName
        } else {
            RefusalReason::Special
        };
        self.problems.push(Refusal {
            path: rel.to_owned(),
            reason,
        });
        Ok(())
    }

    fn unreadable(&mut self, rel: &str, _error: &io::Error) -> Result<(), SandboxError> {
        self.seen.insert(rel.to_owned());
        self.problems.push(Refusal {
            path: rel.to_owned(),
            reason: RefusalReason::Unreadable,
        });
        Ok(())
    }
}

/// Reads the copy in `copy_root` and compares it with `start`, the manifest the copy had when the
/// run began.
///
/// # Errors
///
/// An I/O error when the copy's root cannot be opened.
pub fn extract(
    copy_root: &Path,
    start: &Manifest,
    options: &ExtractOptions,
) -> Result<Extraction, SandboxError> {
    let root = Dir::open_root(copy_root)
        .map_err(|error| SandboxError::io(format!("opening {}", copy_root.display()), error))?;
    let mut reading = Reading::default();
    walk(&root, &options.open_hook, &mut reading)?;
    let Reading {
        manifest,
        problems,
        seen,
    } = reading;

    let mut changes: Vec<Change> = Vec::new();
    for (path, entry) in manifest.iter() {
        let status = match (start.get(path), entry) {
            (None, _) => ChangeStatus::Added,
            (
                Some(ManifestEntry::File {
                    sha256: a, size: x, ..
                }),
                ManifestEntry::File {
                    sha256: b, size: y, ..
                },
            ) if a == b && x == y => continue,
            (Some(ManifestEntry::Link { target: a }), ManifestEntry::Link { target: b })
                if a == b =>
            {
                continue;
            }
            (Some(_), _) => ChangeStatus::Modified,
        };
        let (sha256, bytes) = match entry {
            ManifestEntry::File { size, sha256, .. } => (Some(sha256.clone()), *size),
            ManifestEntry::Link { .. } => (None, 0),
        };
        changes.push(Change {
            path: path.to_owned(),
            status,
            sha256,
            bytes,
        });
    }
    for (path, entry) in start.iter() {
        if !seen.contains(path) {
            let bytes = match entry {
                ManifestEntry::File { size, .. } => *size,
                ManifestEntry::Link { .. } => 0,
            };
            changes.push(Change {
                path: path.to_owned(),
                status: ChangeStatus::Deleted,
                sha256: None,
                bytes,
            });
        }
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));

    let mut refused: BTreeMap<String, RefusalReason> = problems
        .into_iter()
        .map(|problem| (problem.path, problem.reason))
        .collect();

    // Case collisions among the final paths, on a host that folds case.
    let mut by_folded: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    if options.rules.case_insensitive {
        for (path, _) in manifest.iter() {
            by_folded.entry(path.to_lowercase()).or_default().push(path);
        }
    }

    let mut total = 0u64;
    for change in &changes {
        if refused.contains_key(&change.path) {
            continue;
        }
        let involves_link = matches!(manifest.get(&change.path), Some(ManifestEntry::Link { .. }))
            || matches!(start.get(&change.path), Some(ManifestEntry::Link { .. }));
        let reason = if involves_link {
            Some(RefusalReason::Link)
        } else if let Some(reason) = refuse_reason(&change.path, options.rules) {
            Some(reason)
        } else if options.rules.case_insensitive
            && by_folded
                .get(&change.path.to_lowercase())
                .is_some_and(|group| group.len() > 1)
        {
            Some(RefusalReason::CaseCollision)
        } else if change.status != ChangeStatus::Deleted && change.bytes > options.max_file_bytes {
            Some(RefusalReason::TooLarge)
        } else {
            None
        };
        if let Some(reason) = reason {
            refused.insert(change.path.clone(), reason);
            continue;
        }
        if change.status != ChangeStatus::Deleted {
            total = total.saturating_add(change.bytes);
            if options.max_total_bytes > 0 && total > options.max_total_bytes {
                refused.insert(change.path.clone(), RefusalReason::TotalTooLarge);
            }
        }
    }

    let manifest_sha256 = manifest.sha256();
    Ok(Extraction {
        changes,
        refused: refused
            .into_iter()
            .map(|(path, reason)| Refusal { path, reason })
            .collect(),
        manifest,
        manifest_sha256,
    })
}

// ---- Apply --------------------------------------------------------------------------------

#[derive(Clone)]
pub struct ApplyOptions {
    pub rules: HostRules,
    /// Test seam: called before each file of the copy is opened.
    #[doc(hidden)]
    pub open_hook: Option<OpenHook>,
}

impl Default for ApplyOptions {
    fn default() -> Self {
        Self {
            rules: HostRules::current(),
            open_hook: None,
        }
    }
}

/// What apply did.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ApplyReport {
    /// The paths written or removed on the host (including those the host already had).
    pub applied: Vec<String>,
    /// Host paths left alone because they changed during the run or cannot take the change.
    pub conflicts: Vec<Conflict>,
    /// Changes refused here, besides those [`Extraction::refused`] already lists.
    pub refused: Vec<Refusal>,
}

enum Descent {
    Dir(Dir),
    Missing,
    Link,
    NotDir,
}

/// The folder `parts` names under `open_root()`, one handle at a time and never through a link.
fn descend(
    open_root: &dyn Fn() -> io::Result<Dir>,
    parts: &[&str],
    create: bool,
) -> io::Result<Descent> {
    let mut dir = open_root()?;
    for part in parts {
        let name = OsStr::new(part);
        let found = match dir.kind(name) {
            Ok((kind, _, _)) => Some(kind),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        match found {
            Some(Kind::Dir) => {}
            Some(Kind::Link) => return Ok(Descent::Link),
            Some(_) => return Ok(Descent::NotDir),
            None if create => dir.create_dir(name)?,
            None => return Ok(Descent::Missing),
        }
        dir = match dir.open_dir(name) {
            Ok(child) => child,
            // Swapped for a link between the check and the open.
            Err(_) => return Ok(Descent::Link),
        };
    }
    Ok(Descent::Dir(dir))
}

/// Checks the real path of a host folder before anything is written in it: it must lie inside
/// the workspace (`workspace` canonical), and no part of it below the workspace may be `.git`,
/// `.imperium` or a name the host resolves to another. A name that resolves elsewhere, such as an
/// 8.3 short name for `.git`, shows in the real path even though its spelling passed.
///
/// # Errors
///
/// The reason the folder is refused.
pub fn check_final_path(
    workspace: &Path,
    folder: &Path,
    rules: HostRules,
) -> Result<(), RefusalReason> {
    let real = canonical(folder).map_err(|_| RefusalReason::OutsideWorkspace)?;
    let (real_key, ws_key) = (key(&real), key(workspace));
    if !within(&real_key, &ws_key) {
        return Err(RefusalReason::OutsideWorkspace);
    }
    let below: Vec<String> = real
        .strip_prefix(workspace)
        .ok()
        .map(|rest| {
            rest.components()
                .filter_map(|part| match part {
                    Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_else(|| {
            // The two spell the workspace differently (case); count the components instead.
            real.components()
                .skip(ws_key.len())
                .filter_map(|part| match part {
                    Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect()
        });
    if below.is_empty() {
        return Ok(());
    }
    match components_problem(&below.join("/"), rules) {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Copies `from` into `to`, hashing what is written.
fn copy_hashing(from: &mut File, to: &mut File) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        hasher.update(&buffer[..read]);
        to.write_all(&buffer[..read])?;
    }
    to.flush()?;
    Ok(hex(&hasher.finalize()))
}

fn file_sha(dir: &Dir, name: &OsStr) -> io::Result<Option<String>> {
    match dir.kind(name) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
        Ok((Kind::File, _, _)) => {
            let (mut file, _) = dir.open_file(name)?;
            Ok(Some(hash_file(&mut file)?.0))
        }
        Ok((Kind::Link, _, _)) => Err(io::Error::other("host_is_link")),
        Ok((Kind::Dir, _, _)) => Err(io::Error::other("host_is_folder")),
        Ok((Kind::Special(_), _, _)) => Err(io::Error::other("host_is_special")),
    }
}

enum Outcome {
    Applied,
    Conflict(String),
    Refused(RefusalReason),
}

fn set_copied_mode(file: &File, info: &FileInfo) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = file.set_permissions(std::fs::Permissions::from_mode((info.mode & 0o777) | 0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = (file, info);
    }
}

/// Writes the allowed changes of `extraction` from the copy in `copy_root` onto `host_workspace`.
///
/// For each change, the host file must still match the starting manifest: one that changed
/// during the run is a conflict, left alone and listed. A file is written through a temporary
/// file and a rename in the same folder and checked against the hash extraction recorded; a
/// path with a link among its host folders is refused; nothing is written outside
/// `host_workspace`.
///
/// # Errors
///
/// An I/O error when the roots cannot be opened.
pub fn apply(
    host_workspace: &Path,
    copy_root: &Path,
    start: &Manifest,
    extraction: &Extraction,
    options: &ApplyOptions,
) -> Result<ApplyReport, SandboxError> {
    let workspace = canonical(host_workspace).map_err(|error| {
        SandboxError::io(format!("reading {}", host_workspace.display()), error)
    })?;
    let open_host = || Dir::open_root(&workspace);
    let open_copy = || Dir::open_root(copy_root);
    // Fail early, with the folder's name, rather than once per file.
    open_host()
        .map_err(|error| SandboxError::io(format!("opening {}", workspace.display()), error))?;
    open_copy()
        .map_err(|error| SandboxError::io(format!("opening {}", copy_root.display()), error))?;

    let refused: BTreeSet<&str> = extraction
        .refused
        .iter()
        .map(|refusal| refusal.path.as_str())
        .collect();
    let mut report = ApplyReport::default();
    for change in &extraction.changes {
        if refused.contains(change.path.as_str()) {
            continue;
        }
        let outcome = apply_one(&workspace, &open_host, &open_copy, start, change, options);
        match outcome {
            Ok(Outcome::Applied) => report.applied.push(change.path.clone()),
            Ok(Outcome::Conflict(reason)) => report.conflicts.push(Conflict {
                path: change.path.clone(),
                reason,
            }),
            Ok(Outcome::Refused(reason)) => report.refused.push(Refusal {
                path: change.path.clone(),
                reason,
            }),
            Err(error) => report.conflicts.push(Conflict {
                path: change.path.clone(),
                reason: format!("io_error: {error}"),
            }),
        }
    }
    Ok(report)
}

fn apply_one(
    workspace: &Path,
    open_host: &dyn Fn() -> io::Result<Dir>,
    open_copy: &dyn Fn() -> io::Result<Dir>,
    start: &Manifest,
    change: &Change,
    options: &ApplyOptions,
) -> io::Result<Outcome> {
    let parts: Vec<&str> = change.path.split('/').collect();
    let Some((name, parents)) = parts.split_last() else {
        return Ok(Outcome::Refused(RefusalReason::InvalidName));
    };
    // Defence in depth: extraction already refused these spellings.
    if let Some(reason) = refuse_reason(&change.path, options.rules) {
        return Ok(Outcome::Refused(reason));
    }
    let name_os = OsStr::new(name);
    let deleting = change.status == ChangeStatus::Deleted;

    let host_dir = match descend(open_host, parents, !deleting)? {
        Descent::Dir(dir) => dir,
        Descent::Missing => return Ok(Outcome::Applied),
        Descent::Link => return Ok(Outcome::Refused(RefusalReason::ParentLink)),
        Descent::NotDir => return Ok(Outcome::Conflict("parent_is_not_a_folder".to_owned())),
    };
    let mut folder = workspace.to_path_buf();
    folder.extend(parents);
    if let Err(reason) = check_final_path(workspace, &folder, options.rules) {
        return Ok(Outcome::Refused(reason));
    }

    let host_sha = match file_sha(&host_dir, name_os) {
        Ok(sha) => sha,
        Err(error) if error.to_string().starts_with("host_is_") => {
            return Ok(Outcome::Conflict(error.to_string()));
        }
        Err(error) => return Err(error),
    };
    let start_sha = match start.get(&change.path) {
        Some(ManifestEntry::File { sha256, .. }) => Some(sha256.as_str()),
        _ => None,
    };
    let new_sha = change.sha256.as_deref();

    if deleting {
        return match host_sha.as_deref() {
            None => Ok(Outcome::Applied),
            Some(sha) if Some(sha) == start_sha => {
                host_dir.remove_file(name_os)?;
                Ok(Outcome::Applied)
            }
            Some(_) => Ok(Outcome::Conflict("host_changed".to_owned())),
        };
    }

    // The host file must be what the run started from (or absent, for a new file); one that
    // already holds the new content needs nothing.
    match (host_sha.as_deref(), start_sha) {
        (None, None) => {}
        (Some(sha), _) if Some(sha) == new_sha => return Ok(Outcome::Applied),
        (Some(sha), Some(before)) if sha == before => {}
        _ => return Ok(Outcome::Conflict("host_changed".to_owned())),
    }

    // Read the copy's file through a link-free open, and write it to a temporary file next to
    // its destination; the rename puts it in place only if it is what extraction hashed.
    let copy_dir = match descend(open_copy, parents, false)? {
        Descent::Dir(dir) => dir,
        _ => return Ok(Outcome::Refused(RefusalReason::Unreadable)),
    };
    if let Some(hook) = &options.open_hook {
        hook(&change.path);
    }
    let Ok((mut source, info)) = copy_dir.open_file(name_os) else {
        return Ok(Outcome::Refused(RefusalReason::Unreadable));
    };
    let temp_name = format!(
        ".imperium-apply-{}-{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let temp_os = OsStr::new(&temp_name);
    let mut temp = host_dir.create_new(temp_os, info.mode | 0o600)?;
    let written = copy_hashing(&mut source, &mut temp);
    set_copied_mode(&temp, &info);
    drop(temp);
    match written {
        Ok(sha) if Some(sha.as_str()) == new_sha => {}
        Ok(_) => {
            let _ = host_dir.remove_file(temp_os);
            return Ok(Outcome::Conflict(
                "copy_changed_after_extraction".to_owned(),
            ));
        }
        Err(error) => {
            let _ = host_dir.remove_file(temp_os);
            return Err(error);
        }
    }
    if let Err(error) = host_dir.rename(temp_os, name_os) {
        let _ = host_dir.remove_file(temp_os);
        return Err(error);
    }
    Ok(Outcome::Applied)
}

// ---- Diff ---------------------------------------------------------------------------------

fn read_text(file: &mut File) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES).read_to_end(&mut bytes)?;
    if bytes.contains(&0) {
        return Ok(None);
    }
    Ok(String::from_utf8(bytes).ok())
}

/// A unified diff of the changes that [`apply`] would write: text files as a diff against what
/// the host holds now, binary files by name. Refused changes are left out.
///
/// # Errors
///
/// An I/O error when the roots cannot be opened.
pub fn diff(
    host_workspace: &Path,
    copy_root: &Path,
    extraction: &Extraction,
) -> Result<String, SandboxError> {
    let workspace = canonical(host_workspace).map_err(|error| {
        SandboxError::io(format!("reading {}", host_workspace.display()), error)
    })?;
    let open_host = || Dir::open_root(&workspace);
    let open_copy = || Dir::open_root(copy_root);
    let refused: BTreeSet<&str> = extraction
        .refused
        .iter()
        .map(|refusal| refusal.path.as_str())
        .collect();
    let mut out = String::new();
    for change in &extraction.changes {
        if refused.contains(change.path.as_str()) {
            continue;
        }
        let parts: Vec<&str> = change.path.split('/').collect();
        let Some((name, parents)) = parts.split_last() else {
            continue;
        };
        let read = |open: &dyn Fn() -> io::Result<Dir>| -> io::Result<Option<Option<String>>> {
            let Descent::Dir(dir) = descend(open, parents, false)? else {
                return Ok(None);
            };
            match dir.open_file(OsStr::new(name)) {
                Ok((mut file, _)) => Ok(Some(read_text(&mut file)?)),
                Err(_) => Ok(None),
            }
        };
        let old = if change.status == ChangeStatus::Added {
            None
        } else {
            read(&open_host).unwrap_or(None)
        };
        let new = if change.status == ChangeStatus::Deleted {
            None
        } else {
            read(&open_copy).unwrap_or(None)
        };
        let (old_name, new_name) = (
            if change.status == ChangeStatus::Added {
                "/dev/null".to_owned()
            } else {
                format!("a/{}", change.path)
            },
            if change.status == ChangeStatus::Deleted {
                "/dev/null".to_owned()
            } else {
                format!("b/{}", change.path)
            },
        );
        match (old, new) {
            // Binary (or unreadable) on either side.
            (Some(None), _) | (_, Some(None)) => {
                out.push_str(&format!("Binary files {old_name} and {new_name} differ\n"));
            }
            (old, new) => {
                let old = old.flatten().unwrap_or_default();
                let new = new.flatten().unwrap_or_default();
                let text = similar::TextDiff::from_lines(&old, &new);
                out.push_str(
                    &text
                        .unified_diff()
                        .context_radius(3)
                        .header(&old_name, &new_name)
                        .to_string(),
                );
            }
        }
    }
    Ok(out)
}
