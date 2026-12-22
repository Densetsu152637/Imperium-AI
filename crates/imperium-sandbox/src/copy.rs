//! The link-safe copy of a workspace into a run folder.
//!
//! Every entry is opened without following links and checked on its handle; only regular files
//! and folders are copied, from the open handle. Symbolic links are recreated as links (never
//! followed), junctions and other reparse points, FIFOs, sockets and devices are skipped and
//! reported. Files the safety floor guards as secrets are left out and listed.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use imperium_api::glob::{exact, wide};
use serde::Serialize;

use crate::{
    OpenHook, SandboxError,
    fsx::{Dir, FileInfo},
    manifest::{Manifest, ManifestEntry, hash_file},
    paths::{FOLDS_CASE, canonical, is_secret_name},
    walk::{FileSlot, Visitor, walk},
};

/// Names that the secret patterns do not hold, which a copy leaves out as well.
const EXTRA_SECRET_PATTERNS: &[&str] = &[
    "credentials.toml",
    "*.p12",
    "*.pfx",
    "id_dsa*",
    ".git-credentials",
    "credentials.json",
];

/// What the copy takes and leaves out.
#[derive(Clone, Default)]
pub struct CopyOptions {
    /// Refuse a workspace with more than this many bytes to copy, before copying anything.
    pub max_bytes: u64,
    /// Globs of paths to leave out (`target`, `node_modules/`, `*.pyc`, `build/**`).
    pub exclude: Vec<String>,
    /// Files the secret patterns would leave out that are copied anyway, named one by one
    /// (relative to the workspace, or inside it).
    pub include_secret: Vec<PathBuf>,
    /// Test seam: called before each file is opened.
    #[doc(hidden)]
    pub open_hook: Option<OpenHook>,
}

/// Why a path was left out of the copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExcludeReason {
    /// Its name matches a secret pattern of the safety floor (or one of the added names).
    SecretPattern,
    /// It matches a `--sandbox-exclude` glob.
    ExcludeGlob,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Excluded {
    pub path: String,
    pub reason: ExcludeReason,
}

/// A path the copy did not take.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub path: String,
    /// `fifo`, `socket`, `device`, `special`, `reparse_point`, `link_unsupported`,
    /// `non_utf8_name`, `too_deep`, `mount_point`, `unreadable` or `changed_during_copy`.
    pub reason: String,
}

/// A symbolic link recreated in the copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LinkNote {
    pub path: String,
    pub target: String,
}

/// A file with more than one hard link in the source (copied once, as its own file).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HardLink {
    pub path: String,
    pub nlink: u64,
}

/// What a copy took and what it left out.
#[derive(Clone, Debug, Default, Serialize)]
pub struct CopyReport {
    /// The copy as made: every file with its size and hash, every link.
    pub manifest: Manifest,
    pub excluded: Vec<Excluded>,
    pub skipped: Vec<Skipped>,
    pub links: Vec<LinkNote>,
    pub hard_links: Vec<HardLink>,
    pub copy_bytes: u64,
    pub copy_files: u64,
}

/// Whether an exclusion covers `rel`. Exclusions match widely, as deny rules do: `**/name` also
/// leaves out names that end with `name`.
fn excluded_by_glob(globs: &[String], rel: &str, is_dir: bool) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    globs.iter().any(|pattern| {
        let pattern = pattern.replace('\\', "/");
        let mut pattern = pattern.trim_start_matches("./");
        let dirs_only = pattern.ends_with('/');
        pattern = pattern.trim_end_matches('/');
        if pattern.is_empty() || (dirs_only && !is_dir) {
            return false;
        }
        if pattern.contains('/') {
            wide(pattern, rel, FOLDS_CASE)
                || pattern
                    .strip_suffix("/**")
                    .is_some_and(|dir| wide(dir, rel, FOLDS_CASE))
        } else {
            wide(pattern, name, FOLDS_CASE)
        }
    })
}

pub(crate) fn is_extra_secret(name: &str) -> bool {
    EXTRA_SECRET_PATTERNS
        .iter()
        .any(|pattern| exact(pattern, name, FOLDS_CASE))
}

pub(crate) fn is_secret(name: &str) -> bool {
    is_secret_name(name) || is_extra_secret(name)
}

/// The relative `/` form of a named secret file, refused when it is a pattern or lies outside
/// the workspace.
fn include_key(root: &Path, named: &Path) -> Result<String, SandboxError> {
    let text = named.to_string_lossy().replace('\\', "/");
    if text.contains(['*', '?', '[']) {
        return Err(SandboxError::IncludeSecretPattern(text));
    }
    let relative = if named.is_absolute() {
        let canonical_named = canonical(named).unwrap_or_else(|_| named.to_path_buf());
        canonical_named
            .strip_prefix(root)
            .map_err(|_| SandboxError::IncludeSecretOutside(named.to_path_buf()))?
            .to_string_lossy()
            .replace('\\', "/")
    } else {
        text
    };
    let relative = relative.trim_start_matches("./").to_owned();
    if relative.is_empty() || relative.split('/').any(|part| part == "..") {
        return Err(SandboxError::IncludeSecretOutside(named.to_path_buf()));
    }
    Ok(if FOLDS_CASE {
        relative.to_lowercase()
    } else {
        relative
    })
}

/// Adds up what a copy would take, without opening any file.
struct Scan<'a> {
    options: &'a CopyOptions,
    include: &'a [String],
    bytes: u64,
}

fn leaves_out(
    options: &CopyOptions,
    include: &[String],
    rel: &str,
    is_dir: bool,
) -> Option<ExcludeReason> {
    if excluded_by_glob(&options.exclude, rel, is_dir) {
        return Some(ExcludeReason::ExcludeGlob);
    }
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let key = if FOLDS_CASE {
        rel.to_lowercase()
    } else {
        rel.to_owned()
    };
    if !is_dir && is_secret(name) && !include.contains(&key) {
        return Some(ExcludeReason::SecretPattern);
    }
    None
}

impl Visitor for Scan<'_> {
    fn dir(&mut self, rel: &str) -> Result<bool, SandboxError> {
        Ok(leaves_out(self.options, self.include, rel, true).is_none())
    }
    fn file(&mut self, rel: &str, slot: &FileSlot<'_>) -> Result<(), SandboxError> {
        if leaves_out(self.options, self.include, rel, false).is_none() {
            self.bytes = self.bytes.saturating_add(slot.size);
        }
        Ok(())
    }
    fn link(&mut self, _rel: &str, _target: Option<String>) -> Result<(), SandboxError> {
        Ok(())
    }
    fn special(&mut self, _rel: &str, _what: &'static str) -> Result<(), SandboxError> {
        Ok(())
    }
    fn unreadable(&mut self, _rel: &str, _error: &io::Error) -> Result<(), SandboxError> {
        Ok(())
    }
}

struct Writer<'a> {
    options: &'a CopyOptions,
    include: &'a [String],
    destination: &'a Path,
    report: CopyReport,
}

impl Writer<'_> {
    fn target(&self, rel: &str) -> PathBuf {
        let mut path = self.destination.to_path_buf();
        path.extend(rel.split('/'));
        path
    }

    fn skip(&mut self, rel: &str, reason: &str) {
        self.report.skipped.push(Skipped {
            path: rel.to_owned(),
            reason: reason.to_owned(),
        });
    }

    fn copy_file(&mut self, rel: &str, slot: &FileSlot<'_>) -> Result<(), SandboxError> {
        let (mut source, info) = match slot.open() {
            Ok(opened) => opened,
            Err(error) => {
                // Swapped for a link, or removed, after the walk saw it: never followed.
                let reason = if error.kind() == io::ErrorKind::PermissionDenied {
                    "unreadable"
                } else {
                    "changed_during_copy"
                };
                self.skip(rel, reason);
                return Ok(());
            }
        };
        let target = self.target(rel);
        let io_error = |what: &str, error: io::Error| {
            SandboxError::io(format!("{what} {}", target.display()), error)
        };
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|error| io_error("creating", error))?;
        // At most one byte past what the cap leaves, so a file that grew since the walk, or a
        // special file that reads without end, cannot fill the disk before the cap is checked.
        let allowed = if self.options.max_bytes > 0 {
            self.options
                .max_bytes
                .saturating_sub(self.report.copy_bytes)
                .saturating_add(1)
        } else {
            u64::MAX
        };
        let copied = io::copy(&mut io::Read::take(&mut source, allowed), &mut out)
            .map_err(|error| io_error("copying to", error))?;
        drop(out);
        set_mode(&target, &info);
        // The manifest holds what the copy contains, read back from the copy.
        let mut written =
            fs::File::open(&target).map_err(|error| io_error("reading back", error))?;
        let (sha256, size) = hash_file(&mut written).map_err(|error| io_error("hashing", error))?;
        debug_assert_eq!(size, copied);
        self.report.copy_bytes = self.report.copy_bytes.saturating_add(size);
        if self.options.max_bytes > 0 && self.report.copy_bytes > self.options.max_bytes {
            return Err(SandboxError::CopyTooLarge {
                bytes: self.report.copy_bytes,
                cap: self.options.max_bytes,
            });
        }
        self.report.copy_files += 1;
        if info.nlink > 1 {
            self.report.hard_links.push(HardLink {
                path: rel.to_owned(),
                nlink: info.nlink,
            });
        }
        self.report.manifest.insert(
            rel.to_owned(),
            ManifestEntry::File {
                size,
                sha256,
                nlink: info.nlink,
            },
        );
        Ok(())
    }
}

#[cfg(unix)]
fn set_mode(target: &Path, info: &FileInfo) {
    use std::os::unix::fs::PermissionsExt as _;
    // Keep the execute bits; the owner can always read and write its own copy.
    let _ = fs::set_permissions(
        target,
        fs::Permissions::from_mode((info.mode & 0o777) | 0o600),
    );
}

#[cfg(not(unix))]
fn set_mode(_target: &Path, _info: &FileInfo) {}

impl Visitor for Writer<'_> {
    fn dir(&mut self, rel: &str) -> Result<bool, SandboxError> {
        if let Some(reason) = leaves_out(self.options, self.include, rel, true) {
            self.report.excluded.push(Excluded {
                path: rel.to_owned(),
                reason,
            });
            return Ok(false);
        }
        let target = self.target(rel);
        fs::create_dir(&target)
            .map_err(|error| SandboxError::io(format!("creating {}", target.display()), error))?;
        Ok(true)
    }

    fn file(&mut self, rel: &str, slot: &FileSlot<'_>) -> Result<(), SandboxError> {
        if let Some(reason) = leaves_out(self.options, self.include, rel, false) {
            self.report.excluded.push(Excluded {
                path: rel.to_owned(),
                reason,
            });
            return Ok(());
        }
        self.copy_file(rel, slot)
    }

    fn link(&mut self, rel: &str, target: Option<String>) -> Result<(), SandboxError> {
        if let Some(reason) = leaves_out(self.options, self.include, rel, false) {
            self.report.excluded.push(Excluded {
                path: rel.to_owned(),
                reason,
            });
            return Ok(());
        }
        let target = target.unwrap_or_default();
        if recreate_link(&target, &self.target(rel)) {
            self.report.manifest.insert(
                rel.to_owned(),
                ManifestEntry::Link {
                    target: target.clone(),
                },
            );
            self.report.links.push(LinkNote {
                path: rel.to_owned(),
                target,
            });
        } else if cfg!(windows) {
            self.skip(rel, "reparse_point");
        } else {
            self.skip(rel, "link_unsupported");
        }
        Ok(())
    }

    fn special(&mut self, rel: &str, what: &'static str) -> Result<(), SandboxError> {
        self.skip(rel, what);
        Ok(())
    }

    fn unreadable(&mut self, rel: &str, _error: &io::Error) -> Result<(), SandboxError> {
        self.skip(rel, "changed_during_copy");
        Ok(())
    }
}

/// Recreates a symbolic link from what `readlink` said. Windows links are not recreated: making
/// one needs a privilege, and a reparse point in the copy would be one more thing to trust.
#[cfg(unix)]
fn recreate_link(target: &str, at: &Path) -> bool {
    std::os::unix::fs::symlink(std::ffi::OsStr::new(target), at).is_ok()
}

#[cfg(not(unix))]
fn recreate_link(_target: &str, _at: &Path) -> bool {
    false
}

/// Copies `source` (a canonical workspace path) into `destination` (an existing, empty folder).
///
/// # Errors
///
/// [`SandboxError::CopyTooLarge`] (before anything is copied, when the sizes seen by the walk
/// pass the cap; or during the copy, should the files have grown), a refused
/// `include_secret`, or an I/O error.
pub fn copy_workspace(
    source: &Path,
    destination: &Path,
    options: &CopyOptions,
) -> Result<CopyReport, SandboxError> {
    let root = canonical(source)
        .map_err(|error| SandboxError::io(format!("reading {}", source.display()), error))?;
    let include = options
        .include_secret
        .iter()
        .map(|named| include_key(&root, named))
        .collect::<Result<Vec<_>, _>>()?;
    let open = || {
        Dir::open_root(&root)
            .map_err(|error| SandboxError::io(format!("opening {}", root.display()), error))
    };

    let mut scan = Scan {
        options,
        include: &include,
        bytes: 0,
    };
    walk(&open()?, &None, &mut scan)?;
    if options.max_bytes > 0 && scan.bytes > options.max_bytes {
        return Err(SandboxError::CopyTooLarge {
            bytes: scan.bytes,
            cap: options.max_bytes,
        });
    }

    let mut writer = Writer {
        options,
        include: &include,
        destination,
        report: CopyReport::default(),
    };
    walk(&open()?, &options.open_hook, &mut writer)?;
    Ok(writer.report)
}
